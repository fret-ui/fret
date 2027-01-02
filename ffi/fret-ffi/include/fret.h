#ifndef FRET_H_INCLUDED
#define FRET_H_INCLUDED

#include <stddef.h>
#include <stdint.h>

#ifndef FRET_BYTES_DEFINED
#define FRET_BYTES_DEFINED
typedef struct FretBytes { const uint8_t *data; size_t len; } FretBytes;
#endif
#ifndef FRET_STATUS_DEFINED
#define FRET_STATUS_DEFINED
typedef uint32_t FretStatus;
#endif

#include "fret_render.h"

#ifdef __cplusplus
extern "C" {
#endif

#define FRET_ABI_VERSION UINT32_C(1)

enum {
    FRET_OK = 0,
    FRET_ERR_INVALID_ARGUMENT = 1,
    FRET_ERR_STALE_HANDLE = 2,
    FRET_ERR_CAPACITY = 3,
    FRET_ERR_OUT_OF_MEMORY = 4,
    FRET_ERR_ASSET = 5,
    FRET_ERR_UNSUPPORTED = 6,
    FRET_ERR_BUSY = 7,
    FRET_ERR_REJECTED = 8,
    FRET_ERR_PANIC = 9,
    FRET_ERR_NOT_FOUND = 10
};

/* Keep this caller-owned storage at a stable address. Initialize it to {0} once. */
typedef struct FretContextPool { uintptr_t _opaque[4]; } FretContextPool;
typedef struct FretContextHandle { uint64_t id; } FretContextHandle;
typedef struct FretSessionHandle { uint64_t id; } FretSessionHandle;
typedef struct FretNodeHandle { uint64_t id; } FretNodeHandle;
typedef struct FretSymbolId { uint32_t id; } FretSymbolId;

typedef struct FretChainedStruct {
    uint32_t s_type;
    const struct FretChainedStruct *next_in_chain;
} FretChainedStruct;

enum {
    FRET_CHAIN_SESSION_LIMITS = 1,
    FRET_CHAIN_ASSET_INPUT_ROLES = 2,
    FRET_CHAIN_SURFACE_ENVIRONMENT = 3,
    FRET_CHAIN_ASSET_RESOURCES = 4,
    FRET_CHAIN_WORLD_SPACE_3D = 5
};
enum { FRET_DIRECTION_LTR = 0, FRET_DIRECTION_RTL = 1 };

enum {
    FRET_COLOR_SCHEME_UNSPECIFIED = 0,
    FRET_COLOR_SCHEME_LIGHT = 1,
    FRET_COLOR_SCHEME_DARK = 2
};
enum {
    FRET_REDUCED_MOTION_UNSPECIFIED = 0,
    FRET_REDUCED_MOTION_NO_PREFERENCE = 1,
    FRET_REDUCED_MOTION_REDUCE = 2
};
enum {
    FRET_UNIFORM_FLOAT = 0,
    FRET_UNIFORM_VEC2 = 1,
    FRET_UNIFORM_VEC3 = 2,
    FRET_UNIFORM_VEC4 = 3,
    FRET_UNIFORM_U32 = 4
};
enum {
    FRET_UNIFORM_SEMANTIC_NONE = 0,
    FRET_UNIFORM_SEMANTIC_LINEAR_RGBA = 1
};
enum {
    FRET_CURSOR_DEFAULT = 0,
    FRET_CURSOR_NONE = 1,
    FRET_CURSOR_POINTER = 2,
    FRET_CURSOR_TEXT = 3,
    FRET_CURSOR_CROSSHAIR = 4,
    FRET_CURSOR_GRAB = 5,
    FRET_CURSOR_GRABBING = 6,
    FRET_CURSOR_EW_RESIZE = 7,
    FRET_CURSOR_NS_RESIZE = 8,
    FRET_CURSOR_NESW_RESIZE = 9,
    FRET_CURSOR_NWSE_RESIZE = 10,
    FRET_CURSOR_COL_RESIZE = 11,
    FRET_CURSOR_ROW_RESIZE = 12,
    FRET_CURSOR_MOVE = 13,
    FRET_CURSOR_NW_RESIZE = 14,
    FRET_CURSOR_NE_RESIZE = 15,
    FRET_CURSOR_SW_RESIZE = 16,
    FRET_CURSOR_SE_RESIZE = 17,
    FRET_CURSOR_N_RESIZE = 18,
    FRET_CURSOR_S_RESIZE = 19,
    FRET_CURSOR_E_RESIZE = 20,
    FRET_CURSOR_W_RESIZE = 21,
    FRET_CURSOR_NOT_ALLOWED = 22,
    FRET_CURSOR_WAIT = 23,
    FRET_CURSOR_PROGRESS = 24,
    FRET_CURSOR_HELP = 25,
    FRET_CURSOR_CELL = 26,
    FRET_CURSOR_ALIAS = 27,
    FRET_CURSOR_COPY = 28,
    FRET_CURSOR_NO_DROP = 29,
    FRET_CURSOR_CONTEXT_MENU = 30,
    FRET_CURSOR_ALL_SCROLL = 31,
    FRET_CURSOR_ZOOM_IN = 32,
    FRET_CURSOR_ZOOM_OUT = 33
};
enum {
    FRET_POINTER_VERDICT_PASS_THROUGH = 0,
    FRET_POINTER_VERDICT_HOVER_PASSIVE = 1,
    FRET_POINTER_VERDICT_CAPTURED_INTERACTIVE = 2
};
enum {
    FRET_IME_PURPOSE_NORMAL = 0,
    FRET_IME_PURPOSE_PASSWORD = 1,
    FRET_IME_PURPOSE_NUMBER = 2,
    FRET_IME_PURPOSE_DECIMAL = 3,
    FRET_IME_PURPOSE_EMAIL = 4,
    FRET_IME_PURPOSE_URL = 5,
    FRET_IME_PURPOSE_PHONE = 6,
    FRET_IME_PURPOSE_SEARCH = 7
};
enum {
    FRET_WAKE_PARKED = 0,
    FRET_WAKE_CONTINUOUS = 1,
    FRET_WAKE_ONE_SHOT_DEADLINE = 2
};
#define FRET_DAMAGE_MAX_RECTS 3
enum {
    FRET_WORLD_CULL_NONE = 0,
    FRET_WORLD_CULL_FRONT = 1,
    FRET_WORLD_CULL_BACK = 2
};
enum {
    FRET_GLYPH_FAMILY_KBM = 0,
    FRET_GLYPH_FAMILY_XBOX = 1,
    FRET_GLYPH_FAMILY_PLAYSTATION = 2,
    FRET_GLYPH_FAMILY_NINTENDO = 3,
    FRET_GLYPH_FAMILY_STEAM_DECK = 4,
    FRET_GLYPH_FAMILY_TOUCH = 5
};

/* Vtable invariants match C allocation plus explicit alignment. Every callback receives
 * user_data first. realloc takes pointer, old size, new size, and alignment in that order.
 * A null allocation or reallocation signals failure. Failed realloc preserves its old block.
 * Supply either all three functions or none. Keep callbacks and their state alive until
 * context destruction. Callbacks must return normally and must not re-enter that pool.
 */
typedef void *(*FretAllocFn)(void *, size_t, size_t);
typedef void *(*FretReallocFn)(void *, void *, size_t, size_t, size_t);
typedef void (*FretFreeFn)(void *, void *, size_t, size_t);
typedef struct FretAllocator {
    FretAllocFn alloc_fn;
    FretReallocFn realloc_fn;
    FretFreeFn free_fn;
    void *user_data;
} FretAllocator;

typedef struct FretVirtualRow { uint64_t key; FretBytes label; } FretVirtualRow;
typedef struct FretVirtualRows {
    const FretVirtualRow *rows;
    uint32_t count;
    uint32_t reserved;
} FretVirtualRows;
/* Return a borrowed row window starting at first, with at most count entries. Keep callback
 * state alive through session destruction, and avoid re-entering the calling pool.
 * Keep its rows and UTF-8 labels live until the next provider call or session destruction.
 */
typedef FretStatus (*FretPullRowsFn)(void *, uint64_t first, uint32_t count, FretVirtualRows *);
typedef struct FretVirtualSource { FretPullRowsFn pull_fn; void *user_data; uint64_t count; } FretVirtualSource;

/* Optional global key lookups for a particular provider version. Return FRET_ERR_NOT_FOUND
 * for a missing key, or FRET_ERR_STALE_HANDLE if the version has been retired. On success,
 * write the requested key or index. Supply both lookups or use index-valued stable keys.
 */
typedef FretStatus (*FretVirtualKeyAtFn)(void *, uint64_t generation, uint64_t revision, uint64_t index, uint64_t *key);
typedef FretStatus (*FretVirtualIndexOfFn)(void *, uint64_t generation, uint64_t revision, uint64_t key, uint64_t *index);
typedef struct FretVirtualWindowDesc {
    const FretChainedStruct *next_in_chain;
    FretBytes adapter_id;
    uint64_t generation;
    uint64_t revision;
    uint64_t first;
    uint32_t visible_count;
    uint32_t overscan;
    float row_height;
    FretVirtualKeyAtFn key_at_fn;
    FretVirtualIndexOfFn index_of_fn;
} FretVirtualWindowDesc;

typedef struct FretContextDesc {
    const FretChainedStruct *next_in_chain;
    FretAllocator allocator;
} FretContextDesc;
typedef struct FretSessionDesc {
    const FretChainedStruct *next_in_chain;
    float width;
    float height;
    float scale;
    uint32_t action_capacity;
    uint32_t action_str_capacity;
    uint32_t direction; /* FRET_DIRECTION_LTR or FRET_DIRECTION_RTL. */
    FretVirtualSource rows;
} FretSessionDesc;
typedef struct FretSessionLimits {
    FretChainedStruct chain;
    uint32_t max_asset_bytes;
    uint32_t max_virtual_rows;
} FretSessionLimits;
typedef struct FretFrameDesc {
    const FretChainedStruct *next_in_chain;
    uint64_t monotonic_ns;
    float delta_seconds;
    float width;
    float height;
    float scale;
} FretFrameDesc;
typedef struct FretNameList {
    const FretBytes *names; /* Nonempty UTF-8 names, each borrowed for the load call. */
    size_t count;
} FretNameList;
typedef struct FretInputRole {
    FretBytes name; /* Unique nonempty UTF-8 role name. */
    uint32_t seat; /* Host seat ID used by fret_session_navigate. */
} FretInputRole;
typedef struct FretAssetInputRoles {
    FretChainedStruct chain; /* FRET_CHAIN_ASSET_INPUT_ROLES. */
    const FretInputRole *roles; /* Borrowed for the load call. */
    size_t count;
} FretAssetInputRoles;
typedef struct FretSafeArea {
    float left;
    float right;
    float top;
    float bottom;
} FretSafeArea;
/* Surface environment preferences and metrics. Pass to fret_session_set_environment()
 * or chain on FretSessionDesc.next_in_chain with s_type = FRET_CHAIN_SURFACE_ENVIRONMENT.
 * Zero values for dpi, font_scale, hud_scale, hdr_headroom, and sdr_white_scale select defaults.
 */
typedef struct FretSurfaceEnvironment {
    FretChainedStruct chain;
    FretSafeArea safe_area;
    float dpi;
    float font_scale;
    float hud_scale;
    float keyboard_inset_bottom;
    float hdr_headroom;
    float sdr_white_scale;
    uint32_t color_scheme;         /* FRET_COLOR_SCHEME_*. */
    uint32_t reduced_motion;       /* FRET_REDUCED_MOTION_*. */
    uint32_t high_contrast;        /* 0 or 1. */
    uint32_t reduced_transparency; /* 0 or 1. */
    uint32_t pointer_coarse;       /* 0 or 1. */
    uint32_t reserved;             /* Must be 0. */
} FretSurfaceEnvironment;
typedef struct FretTextureBinding {
    uint8_t digest[16];
    uint32_t texture_id;
    uint32_t reserved; /* Must be 0. */
} FretTextureBinding;
typedef struct FretIconBinding {
    uint8_t digest[16];
    FretBytes svg_bytes;
} FretIconBinding;
typedef struct FretNamedIconBinding {
    FretBytes name;
    FretBytes svg_bytes;
} FretNamedIconBinding;
typedef struct FretMaterialUniform {
    FretBytes name;
    uint32_t kind;     /* FRET_UNIFORM_*. */
    uint32_t offset;   /* Byte offset within 64-byte uniform block. */
    uint32_t semantic; /* FRET_UNIFORM_SEMANTIC_*. */
    uint32_t required; /* 0 or 1. */
} FretMaterialUniform;
typedef struct FretMaterialBinding {
    FretBytes name;
    FretBytes host_path;
    uint32_t material_id; /* Non-zero host MaterialId. */
    uint32_t reserved;    /* Must be 0. */
    const FretMaterialUniform *uniforms;
    size_t uniform_count;
} FretMaterialBinding;
/* Optional FretAssetDesc extension (s_type = FRET_CHAIN_ASSET_RESOURCES) binding
 * textures, icons, named icon fallbacks, and custom materials at mount time.
 */
typedef struct FretAssetResources {
    FretChainedStruct chain;
    const FretTextureBinding *textures;
    size_t texture_count;
    const FretIconBinding *icons;
    size_t icon_count;
    const FretNamedIconBinding *named_icons;
    size_t named_icon_count;
    const FretMaterialBinding *materials;
    size_t material_count;
} FretAssetResources;
typedef struct FretImeQuery {
    uint32_t active;             /* 1 if a focused editable text node owns IME. */
    uint32_t purpose;            /* FRET_IME_PURPOSE_*. */
    uint32_t clipped;            /* 1 if cursor_rect is fully clipped. */
    uint32_t has_marked_range;   /* 1 if composition marked range is active. */
    uint32_t marked_start_utf16;
    uint32_t marked_end_utf16;
    float cursor_rect[4];        /* [x, y, width, height] in logical px. */
    FretNodeHandle node;
} FretImeQuery;
typedef struct FretWakeDemand {
    uint32_t kind; /* FRET_WAKE_*. */
    uint32_t reserved;
    uint64_t deadline_ns; /* Valid when kind == FRET_WAKE_ONE_SHOT_DEADLINE. */
} FretWakeDemand;
typedef struct FretRect {
    float x;
    float y;
    float width;
    float height;
} FretRect;
typedef struct FretDamageRegion {
    uint32_t is_full;
    uint32_t rect_count;
    FretRect rects[FRET_DAMAGE_MAX_RECTS];
} FretDamageRegion;
typedef struct FretWorldSpaceDesc {
    FretChainedStruct chain; /* FRET_CHAIN_WORLD_SPACE_3D when chained. */
    uint32_t enabled;        /* 1 = WorldSpace3D, 0 = ScreenOverlay. */
    uint32_t cull_face;      /* FRET_WORLD_CULL_*. */
    float pixels_per_unit;   /* Logical px per 3D world unit (> 0). */
    float raster_scale;      /* Physical glyph raster px per logical px (0 => session scale). */
    float model_matrix[16];  /* Column-major 4x4 panel-to-world transform. */
} FretWorldSpaceDesc;
typedef struct FretRay3 {
    float origin[3];
    float dir[3];
} FretRay3;
typedef struct FretWorldHit {
    uint32_t hit;
    uint32_t front_facing;
    float x;
    float y;
    float distance;
    uint32_t reserved;
    FretNodeHandle node;
} FretWorldHit;
typedef struct FretWorldRayEvent {
    FretRay3 ray;
    uint32_t ray_id;
    uint32_t phase;      /* FRET_POINTER_*. */
    uint32_t button;     /* FRET_POINTER_BUTTON_*. */
    uint32_t modifiers;  /* FRET_MOD_*. */
    float dx;
    float dy;
    float max_distance;  /* Optional scene occlusion distance (<= 0 means infinite). */
    uint32_t reserved;   /* Must be 0. */
} FretWorldRayEvent;
typedef struct FretAssetDesc {
    const FretChainedStruct *next_in_chain; /* Optional FretAssetInputRoles / FretAssetResources chain. */
    FretBytes bytes; /* ABI v1 App .fretb. */
    FretBytes entry_name; /* Component name, defaults to Main when empty. */
    uint8_t host_schema_hash[16]; /* Trusted build-time hash of the five 0x0A tables. */
    FretNameList externs; /* Granted public extern keys from the host contract. */
    FretNameList actions; /* Granted action names from the host contract. */
} FretAssetDesc;

#define FRET_TELEMETRY_LANES 8
#define FRET_TELEMETRY_CAPACITY 64

typedef struct FretTelemetryIngress FretTelemetryIngress;
typedef struct FretTelemetryBuffer { float translation[FRET_TELEMETRY_LANES][2]; } FretTelemetryBuffer;

#define FRET_FAST_CHANNEL_DEFAULT_LANES UINT32_C(16)
#define FRET_FAST_CHANNEL_MAX_LANES UINT32_C(64)

/* Zero-layout presentation targets driven by a session fast channel. */
enum {
    FRET_FAST_TARGET_TRANSLATION = 1,      /* [tx, ty] logical px -> Transform2d.translate. */
    FRET_FAST_TARGET_SCALE = 2,            /* [sx, sy] scale factors -> Transform2d.scale. */
    FRET_FAST_TARGET_ROTATION = 3,         /* [radians] clockwise -> Transform2d.rotation. */
    FRET_FAST_TARGET_OPACITY = 4,          /* [opacity] clamped to [0, 1]. */
    FRET_FAST_TARGET_BACKGROUND_COLOR = 5, /* [r, g, b, a] linear RGBA (alpha clamped to [0, 1]). */
    FRET_FAST_TARGET_TEXT_COLOR = 6,       /* [r, g, b, a] linear RGBA (alpha clamped to [0, 1]). */
    FRET_FAST_TARGET_BORDER_COLOR = 7,     /* [r, g, b, a] linear RGBA (alpha clamped to [0, 1]). */
    FRET_FAST_TARGET_TINT = 8,             /* [r, g, b, a] linear RGBA (alpha clamped to [0, 1]). */
    FRET_FAST_TARGET_MATERIAL_VEC4 = 9     /* [x, y, z, w] 16-byte LE custom material parameters. */
};

typedef struct FretFastChannelIngress FretFastChannelIngress;
typedef struct FretFastChannelDesc {
    const FretChainedStruct *next_in_chain;
    uint32_t lane_count; /* 0 selects FRET_FAST_CHANNEL_DEFAULT_LANES; max FRET_FAST_CHANNEL_MAX_LANES. */
    uint32_t reserved;   /* Must be 0. */
} FretFastChannelDesc;
typedef struct FretFastChannelBindDesc {
    const FretChainedStruct *next_in_chain;
    uint32_t lane;       /* Lane index in [0, lane_count). */
    uint32_t target;     /* FRET_FAST_TARGET_*. */
    FretNodeHandle node; /* Live occupant handle from fret_session_find_node or hit_test. */
    float deadzone;      /* Non-negative finite Euclidean change threshold; 0.0 applies every change. */
    uint32_t reserved;   /* Must be 0. */
} FretFastChannelBindDesc;
typedef struct FretFastChannelWrite {
    uint32_t lane;   /* Lane index in [0, lane_count). */
    uint32_t count;  /* Active component count in values (1..=4). */
    float values[4]; /* Finite float components; trailing entries beyond count are ignored. */
} FretFastChannelWrite;

enum {
    FRET_POINTER_MOVE = 0, FRET_POINTER_DOWN = 1, FRET_POINTER_UP = 2,
    FRET_POINTER_CANCEL = 3, FRET_POINTER_LEAVE = 4
};
enum {
    FRET_NAV_UP = 1, FRET_NAV_DOWN = 2, FRET_NAV_LEFT = 3, FRET_NAV_RIGHT = 4,
    FRET_NAV_CONFIRM = 5, FRET_NAV_CANCEL = 6
};
enum {
    FRET_INPUT_POINTER = 1, FRET_INPUT_WHEEL = 2, FRET_INPUT_NAVIGATE = 3, FRET_INPUT_TEXT = 4,
    FRET_INPUT_KEY = 5, FRET_INPUT_TOUCH = 6, FRET_INPUT_GAMEPAD_BUTTON = 7,
    FRET_INPUT_GAMEPAD_AXIS = 8, FRET_INPUT_IME_PREEDIT = 9
};
enum { FRET_KEY_DOWN = 0, FRET_KEY_UP = 1 };
enum { FRET_TOUCH_START = 0, FRET_TOUCH_MOVE = 1, FRET_TOUCH_END = 2, FRET_TOUCH_CANCEL = 3 };
enum {
    FRET_POINTER_BUTTON_PRIMARY = 0, FRET_POINTER_BUTTON_SECONDARY = 1,
    FRET_POINTER_BUTTON_MIDDLE = 2, FRET_POINTER_BUTTON_BACK = 3, FRET_POINTER_BUTTON_FORWARD = 4
};
enum {
    FRET_INPUT_DEVICE_GAMEPAD = 0, FRET_INPUT_DEVICE_KEYBOARD = 1,
    FRET_INPUT_DEVICE_MOUSE = 2, FRET_INPUT_DEVICE_TOUCH = 3,
    FRET_INPUT_DEVICE_STYLUS = 4, FRET_INPUT_DEVICE_RAY_3D = 5
};
enum {
    FRET_MOD_SHIFT = 1u << 0, FRET_MOD_CTRL = 1u << 1, FRET_MOD_ALT = 1u << 2,
    FRET_MOD_META = 1u << 3, FRET_MOD_CAPS_LOCK = 1u << 4, FRET_MOD_NUM_LOCK = 1u << 5
};
enum {
    FRET_KEY_UNIDENTIFIED = 0, FRET_KEY_CHARACTER = 1, FRET_KEY_TAB = 2, FRET_KEY_ENTER = 3,
    FRET_KEY_ESCAPE = 4, FRET_KEY_SPACE = 5, FRET_KEY_BACKSPACE = 6, FRET_KEY_DELETE = 7,
    FRET_KEY_HOME = 8, FRET_KEY_END = 9, FRET_KEY_PAGE_UP = 10, FRET_KEY_PAGE_DOWN = 11,
    FRET_KEY_ARROW_UP = 12, FRET_KEY_ARROW_DOWN = 13, FRET_KEY_ARROW_LEFT = 14, FRET_KEY_ARROW_RIGHT = 15,
    FRET_KEY_CONTEXT_MENU = 16, FRET_KEY_MODIFIER = 17, FRET_KEY_CAPS_LOCK = 18, FRET_KEY_NUM_LOCK = 19,
    FRET_KEY_INSERT = 20, FRET_KEY_PRINT_SCREEN = 21,
    FRET_KEY_F1 = 22, FRET_KEY_F2 = 23, FRET_KEY_F3 = 24, FRET_KEY_F4 = 25,
    FRET_KEY_F5 = 26, FRET_KEY_F6 = 27, FRET_KEY_F7 = 28, FRET_KEY_F8 = 29,
    FRET_KEY_F9 = 30, FRET_KEY_F10 = 31, FRET_KEY_F11 = 32, FRET_KEY_F12 = 33,
    FRET_KEY_F13 = 34, FRET_KEY_F14 = 35, FRET_KEY_F15 = 36, FRET_KEY_F16 = 37,
    FRET_KEY_F17 = 38, FRET_KEY_F18 = 39, FRET_KEY_F19 = 40, FRET_KEY_F20 = 41,
    FRET_KEY_F21 = 42, FRET_KEY_F22 = 43, FRET_KEY_F23 = 44, FRET_KEY_F24 = 45,
    FRET_KEY_NUMPAD_0 = 46, FRET_KEY_NUMPAD_1 = 47, FRET_KEY_NUMPAD_2 = 48, FRET_KEY_NUMPAD_3 = 49,
    FRET_KEY_NUMPAD_4 = 50, FRET_KEY_NUMPAD_5 = 51, FRET_KEY_NUMPAD_6 = 52, FRET_KEY_NUMPAD_7 = 53,
    FRET_KEY_NUMPAD_8 = 54, FRET_KEY_NUMPAD_9 = 55, FRET_KEY_NUMPAD_ADD = 56, FRET_KEY_NUMPAD_SUBTRACT = 57,
    FRET_KEY_NUMPAD_MULTIPLY = 58, FRET_KEY_NUMPAD_DIVIDE = 59, FRET_KEY_NUMPAD_DECIMAL = 60,
    FRET_KEY_NUMPAD_ENTER = 61, FRET_KEY_MEDIA_PLAY_PAUSE = 62, FRET_KEY_MEDIA_STOP = 63,
    FRET_KEY_MEDIA_NEXT = 64, FRET_KEY_MEDIA_PREV = 65, FRET_KEY_VOLUME_UP = 66,
    FRET_KEY_VOLUME_DOWN = 67, FRET_KEY_VOLUME_MUTE = 68,
    FRET_KEY_GAMEPAD_SOUTH = 69, FRET_KEY_GAMEPAD_EAST = 70, FRET_KEY_GAMEPAD_WEST = 71,
    FRET_KEY_GAMEPAD_NORTH = 72, FRET_KEY_GAMEPAD_L1 = 73, FRET_KEY_GAMEPAD_R1 = 74,
    FRET_KEY_GAMEPAD_L2 = 75, FRET_KEY_GAMEPAD_R2 = 76, FRET_KEY_GAMEPAD_START = 77,
    FRET_KEY_GAMEPAD_SELECT = 78, FRET_KEY_GAMEPAD_L3 = 79, FRET_KEY_GAMEPAD_R3 = 80
};
enum {
    FRET_GAMEPAD_BUTTON_SOUTH = 1, FRET_GAMEPAD_BUTTON_EAST = 2, FRET_GAMEPAD_BUTTON_WEST = 3,
    FRET_GAMEPAD_BUTTON_NORTH = 4, FRET_GAMEPAD_BUTTON_L1 = 5, FRET_GAMEPAD_BUTTON_R1 = 6,
    FRET_GAMEPAD_BUTTON_L2 = 7, FRET_GAMEPAD_BUTTON_R2 = 8, FRET_GAMEPAD_BUTTON_START = 9,
    FRET_GAMEPAD_BUTTON_SELECT = 10, FRET_GAMEPAD_BUTTON_L3 = 11, FRET_GAMEPAD_BUTTON_R3 = 12
};
enum {
    FRET_GAMEPAD_AXIS_LEFT_X = 0, FRET_GAMEPAD_AXIS_LEFT_Y = 1,
    FRET_GAMEPAD_AXIS_RIGHT_X = 2, FRET_GAMEPAD_AXIS_RIGHT_Y = 3,
    FRET_GAMEPAD_AXIS_L2 = 4, FRET_GAMEPAD_AXIS_R2 = 5
};
typedef struct FretKeyEvent {
    uint32_t phase;        /* FRET_KEY_DOWN or FRET_KEY_UP. */
    uint32_t key_code;     /* FRET_KEY_*. */
    uint32_t physical_key; /* USB HID usage (page 0x07), 0 if unavailable. */
    uint32_t modifiers;    /* FRET_MOD_* bitmask. */
    uint32_t repeat;       /* 0 or 1 (must be 0 on FRET_KEY_UP). */
    uint32_t reserved;     /* Must be 0. */
    FretBytes text;        /* UTF-8 text when key_code == FRET_KEY_CHARACTER. */
} FretKeyEvent;
typedef struct FretTouchEvent {
    uint64_t touch_id;
    uint32_t phase;     /* FRET_TOUCH_*. */
    uint32_t modifiers; /* FRET_MOD_* bitmask. */
    float x;
    float y;
    float dx;
    float dy;
} FretTouchEvent;
enum {
    FRET_CANCEL_CONTROLLER_DISCONNECTED = 1, FRET_CANCEL_OS_OVERLAY = 2, FRET_CANCEL_HOST = 3
};
enum { FRET_A11Y_FOCUS = 1, FRET_A11Y_POLITE = 2, FRET_A11Y_ASSERTIVE = 3 };
typedef struct FretA11yAlert { uint32_t kind; uint32_t reserved; FretBytes text; } FretA11yAlert;
typedef struct FretA11yAlerts { const FretA11yAlert *alerts; size_t count; } FretA11yAlerts;

enum {
    FRET_PATCH_NULL = 1, FRET_PATCH_BOOL = 2, FRET_PATCH_I64 = 3, FRET_PATCH_U64 = 4,
    FRET_PATCH_F64 = 5, FRET_PATCH_SYMBOL = 6, FRET_PATCH_FORMAT_SCALAR = 7, FRET_PATCH_UTF8 = 8
};
enum {
    FRET_ACTION_TRIGGER = 1, FRET_ACTION_EDIT = 2, FRET_ACTION_SETTLEMENT = 3,
    FRET_ACTION_PATCH_RESULT = 4, FRET_ACTION_OTHER = 5
};
enum { FRET_PHASE_BEGIN = 1, FRET_PHASE_LIVE = 2, FRET_PHASE_COMMIT = 3, FRET_PHASE_CANCEL = 4 };
enum { FRET_EDIT_ABSOLUTE = 1, FRET_EDIT_RELATIVE = 2, FRET_EDIT_RATIO = 3 };
enum {
    FRET_REASON_PROGRAMMATIC = 0, FRET_REASON_ESCAPE = 1, FRET_REASON_OUTSIDE_PRESS = 2,
    FRET_REASON_TRIGGER_TOGGLE = 3, FRET_REASON_DRAG = 4, FRET_REASON_TYPING = 5,
    FRET_REASON_IME_COMMIT = 6, FRET_REASON_STEP_KEY = 7, FRET_REASON_WHEEL = 8,
    FRET_REASON_BLUR = 9, FRET_REASON_CAPTURE_LOST = 10, FRET_REASON_EXTERNAL = 11
};
enum {
    FRET_SOURCE_PROGRAMMATIC = 0, FRET_SOURCE_MOUSE = 1, FRET_SOURCE_TOUCH = 2,
    FRET_SOURCE_PEN = 3, FRET_SOURCE_RAY_3D = 4, FRET_SOURCE_GAMEPAD = 5,
    FRET_SOURCE_KEYBOARD = 6, FRET_SOURCE_AGENT = 7
};
enum {
    FRET_VALUE_ABSENT = 0, FRET_VALUE_NULL = 1, FRET_VALUE_BOOL = 2,
    FRET_VALUE_I64 = 3, FRET_VALUE_U64 = 4, FRET_VALUE_F64 = 5, FRET_VALUE_UTF8 = 6,
    FRET_VALUE_LIST = 7, FRET_VALUE_OBJECT = 8, FRET_VALUE_VEC2 = 9, FRET_VALUE_VEC3 = 10,
    FRET_VALUE_VEC4 = 11, FRET_VALUE_COLOR = 12, FRET_VALUE_TEXTURE = 13, FRET_VALUE_LENGTH = 14
};
typedef struct FretTapeRange { uint32_t offset; uint32_t len; } FretTapeRange;
/* One host input event in a FretInputBatch. Zero-initialize unused fields for the chosen kind. */
typedef struct FretInputEvent {
    uint32_t kind;       /* FRET_INPUT_* event kind. */
    uint32_t phase;      /* FRET_POINTER_* / FRET_KEY_* / FRET_TOUCH_* / IME has_selection. */
    uint32_t button;     /* FRET_POINTER_BUTTON_* / FRET_KEY_* / FRET_GAMEPAD_BUTTON_* / FRET_GAMEPAD_AXIS_*. */
    uint32_t navigation; /* FRET_NAV_* / physical_key (HID) / touch_id low 32 bits. */
    uint32_t device;     /* FRET_INPUT_DEVICE_* / repeat (0|1) / touch_id high 32 bits / IME sel_start. */
    uint32_t seat;       /* Host seat ID / IME sel_end. */
    uint32_t modifiers;  /* FRET_MOD_* bitmask (pointer, wheel, key, touch). */
    uint32_t reserved;   /* Must be 0. */
    float x;             /* Logical X (pointer/wheel/touch) or axis value (gamepad axis). */
    float y;             /* Logical Y (pointer/wheel/touch). */
    float dx;            /* Logical X delta (pointer/wheel/touch move). */
    float dy;            /* Logical Y delta (pointer/wheel/touch move). */
    FretTapeRange text;  /* UTF-8 byte slice in text_tape (TEXT, KEY Character, IME_PREEDIT). */
} FretInputEvent;
typedef struct FretInputBatch {
    const FretChainedStruct *next_in_chain;
    const FretInputEvent *events;
    size_t count;
    FretBytes text_tape; /* Shared UTF-8 backing tape referenced by FRET_INPUT_TEXT events. */
} FretInputBatch;
typedef struct FretInputBatchResult {
    size_t processed; /* Number of events dispatched from the start of the batch. */
    size_t consumed;  /* Number of dispatched events consumed by retained UI. */
} FretInputBatchResult;
typedef struct FretValuePod {
    uint32_t kind;
    FretTapeRange bytes;
    uint32_t reserved;
    uint64_t bits;
} FretValuePod;
typedef struct FretActionPod {
    uint32_t kind;
    uint32_t phase;
    uint32_t mode;
    uint32_t reason;
    uint32_t cancel_reason;
    FretStatus status;
    uint32_t seat;
    uint32_t channel;
    uint64_t tx;
    uint64_t source_identity;
    uint64_t revision;
    FretTapeRange name;
    FretValuePod payload;
    FretValuePod edit;
    uint32_t source_kind;
    uint32_t flags;
    uint32_t point_bits[2];
} FretActionPod;

/* A receipt ID identifies an edit within its issuing session. */
static inline uint64_t fret_action_receipt_id(const FretActionPod *action) {
    return (action != NULL && (action->flags & 2u)) ? action->revision : 0;
}
typedef struct FretActionFrame {
    const FretActionPod *actions;
    size_t count;
    FretBytes action_str_tape;
} FretActionFrame;

/* Call discipline
 * - Context, session and node handles are scoped to the original pool. Serialize calls on
 *   each pool. Independent pools may be driven on separate UI threads. An id of 0 is null.
 * - All descriptors may be zero-initialized. A null descriptor selects defaults. A zero frame
 *   extent or clock keeps the previous logical size or monotonic time. Use monotonic host time.
 * - Nonempty input spans and known chains must be readable. Out parameters must be writable,
 *   aligned, and disjoint from input, pool storage and earlier returned views. Only read returned
 *   output on success. A null FretBytes pointer is permitted with length 0.
 * - A render packet, action frame or alert stream borrows session storage. Finish using it before
 *   the next mutating UI call on the session. Copy bytes if retaining them in an engine queue.
 * - Quiesce the producer and release any reservation before destroying a session or its context.
 * - After FRET_ERR_PANIC discard the affected session or context before attempting more work.
 */
uint32_t fret_abi_version(void);
float fret_world_raster_scale(float projected_density);
FretStatus fret_context_create(FretContextPool *, const FretContextDesc *, FretContextHandle *);
FretStatus fret_context_destroy(FretContextPool *, FretContextHandle);
FretStatus fret_session_create(FretContextPool *, FretContextHandle, const FretSessionDesc *, FretSessionHandle *);
FretStatus fret_session_destroy(FretContextPool *, FretContextHandle, FretSessionHandle);
/* Verifies the App and schema pin before instantiating the entry.
 * Authored wraps controllers attach during load.
 */
FretStatus fret_session_load_fretb(FretContextPool *, FretContextHandle, FretSessionHandle, const FretAssetDesc *);
/* Invalidates the mounted nodes, publishes cancellation, and leaves input suspended. */
FretStatus fret_session_unload_fretb(FretContextPool *, FretContextHandle, FretSessionHandle);
FretStatus fret_session_register_font(FretContextPool *, FretContextHandle, FretSessionHandle, FretBytes);
/* Resets the persistent glyph/icon atlas (e.g. after GPU device-lost or a dropped frame).
 * The next successful frame re-uploads all visible tiles and stamps FRET_ATLAS_RESET on atlas_ops[0]. */
FretStatus fret_session_reset_atlas(FretContextPool *, FretContextHandle, FretSessionHandle);
FretStatus fret_session_frame(FretContextPool *, FretContextHandle, FretSessionHandle, const FretFrameDesc *, FretRenderPacket *);
/* Resolves an entry component's authored &handle without the & prefix, or a retained node key. */
FretStatus fret_session_find_node(FretContextPool *, FretContextHandle, FretSessionHandle, FretBytes, FretNodeHandle *);
FretStatus fret_session_hit_test(FretContextPool *, FretContextHandle, FretSessionHandle, float, float, FretNodeHandle *);
FretStatus fret_session_pointer(FretContextPool *, FretContextHandle, FretSessionHandle, uint32_t phase, float x, float y, float dx, float dy, uint32_t *consumed);
FretStatus fret_session_navigate(FretContextPool *, FretContextHandle, FretSessionHandle, uint32_t navigation, uint32_t seat, uint32_t *consumed);
FretStatus fret_session_text(FretContextPool *, FretContextHandle, FretSessionHandle, FretBytes, uint32_t *consumed);
FretStatus fret_session_key(FretContextPool *, FretContextHandle, FretSessionHandle, const FretKeyEvent *, uint32_t *consumed);
FretStatus fret_session_touch(FretContextPool *, FretContextHandle, FretSessionHandle, const FretTouchEvent *, uint32_t *consumed);
FretStatus fret_session_gamepad_button(FretContextPool *, FretContextHandle, FretSessionHandle, uint32_t seat, uint32_t button, uint32_t pressed, uint32_t repeat, uint32_t *consumed);
FretStatus fret_session_gamepad_axis(FretContextPool *, FretContextHandle, FretSessionHandle, uint32_t seat, uint32_t axis, float value, uint32_t *consumed);
FretStatus fret_session_set_controller_glyph_family(FretContextPool *, FretContextHandle, FretSessionHandle, uint32_t seat, uint32_t family);
FretStatus fret_session_controller_glyph_family(FretContextPool *, FretContextHandle, FretSessionHandle, uint32_t seat, uint32_t *out_family);
FretStatus fret_session_active_input_device(FretContextPool *, FretContextHandle, FretSessionHandle, uint32_t seat, uint32_t *out_device);
FretStatus fret_session_ime_preedit(FretContextPool *, FretContextHandle, FretSessionHandle, FretBytes text, uint32_t has_selection, uint32_t selection_start_utf16, uint32_t selection_end_utf16, uint32_t *consumed);
FretStatus fret_session_ime_query(FretContextPool *, FretContextHandle, FretSessionHandle, FretImeQuery *out_query);
FretStatus fret_session_cursor_icon(FretContextPool *, FretContextHandle, FretSessionHandle, uint32_t *out_cursor);
FretStatus fret_session_wants_keyboard(FretContextPool *, FretContextHandle, FretSessionHandle, uint32_t *out_wants);
/* Either out_wants or out_verdict may be NULL when not needed. */
FretStatus fret_session_wants_pointer(FretContextPool *, FretContextHandle, FretSessionHandle, uint32_t *out_wants, uint32_t *out_verdict);
FretStatus fret_session_set_environment(FretContextPool *, FretContextHandle, FretSessionHandle, const FretSurfaceEnvironment *env);
FretStatus fret_session_set_direction(FretContextPool *, FretContextHandle, FretSessionHandle, uint32_t direction);
FretStatus fret_session_set_locale(FretContextPool *, FretContextHandle, FretSessionHandle, FretBytes locale_tag);
FretStatus fret_session_wake_demand(FretContextPool *, FretContextHandle, FretSessionHandle, uint64_t monotonic_ns, FretWakeDemand *out_demand);
FretStatus fret_session_damage_region(FretContextPool *, FretContextHandle, FretSessionHandle, FretDamageRegion *out_damage);
FretStatus fret_session_set_world_space(FretContextPool *, FretContextHandle, FretSessionHandle, const FretWorldSpaceDesc *desc);
FretStatus fret_session_world_clip_matrix(FretContextPool *, FretContextHandle, FretSessionHandle, const float view_projection[16], float out_clip_matrix[16]);
FretStatus fret_session_world_ray_hit_test(FretContextPool *, FretContextHandle, FretSessionHandle, const FretRay3 *ray, FretWorldHit *out_hit);
/* out_hit is optional (pass NULL when intersection details are not needed). */
FretStatus fret_session_world_ray_pointer(FretContextPool *, FretContextHandle, FretSessionHandle, const FretWorldRayEvent *event, FretWorldHit *out_hit, uint32_t *out_consumed);
/* Atomically pre-validates and dispatches an ordered batch of host input events.
 *
 * Pre-validation failures (invalid arguments, malformed UTF-8 or tape ranges, capacity
 * limits, unsupported descriptor chains, or FRET_ERR_BUSY while suspended) dispatch zero
 * events and leave out_result and out_consumed_flags untouched.
 *
 * Dispatch-time failures (such as FRET_ERR_REJECTED or FRET_ERR_OUT_OF_MEMORY during
 * pre-batch, mid-batch, or post-batch publication) still write out_result with the exact
 * dispatched prefix (0..=batch->count) and populate out_consumed_flags[0..out_result->processed]
 * when non-null, allowing the caller to recover and resume from batch->events + out_result->processed.
 *
 * out_consumed_flags is optional (pass NULL when not needed); when non-null and batch->count > 0,
 * it must point to at least batch->count writable bytes (need not be pre-initialized).
 */
FretStatus fret_session_dispatch_input_batch(FretContextPool *, FretContextHandle, FretSessionHandle, const FretInputBatch *, FretInputBatchResult *out_result, uint8_t *out_consumed_flags);
FretStatus fret_session_focus(FretContextPool *, FretContextHandle, FretSessionHandle, FretNodeHandle);
FretStatus fret_session_cancel_all(FretContextPool *, FretContextHandle, FretSessionHandle, uint32_t reason);
FretStatus fret_session_resume(FretContextPool *, FretContextHandle, FretSessionHandle);
FretStatus fret_session_announce(FretContextPool *, FretContextHandle, FretSessionHandle, FretBytes, uint32_t priority);
FretStatus fret_session_pull_a11y(FretContextPool *, FretContextHandle, FretSessionHandle, FretA11yAlerts *);
FretStatus fret_session_telemetry(FretContextPool *, FretContextHandle, FretSessionHandle, const FretTelemetryIngress **);
FretStatus fret_session_bind_telemetry(FretContextPool *, FretContextHandle, FretSessionHandle, uint32_t lane, FretNodeHandle);
FretStatus fret_session_tick_telemetry(FretContextPool *, FretContextHandle, FretSessionHandle, uint32_t *changed_mask);
/* Configures (on first call) or borrows the session's generalized real-time fast channel.
 * The returned ingress borrow stays at a stable address until session destruction.
 * Quiesce the designated producer before destroying the session or its context.
 */
FretStatus fret_session_fast_channel(FretContextPool *, FretContextHandle, FretSessionHandle, const FretFastChannelDesc *, const FretFastChannelIngress **);
FretStatus fret_session_fast_channel_bind(FretContextPool *, FretContextHandle, FretSessionHandle, const FretFastChannelBindDesc *);
FretStatus fret_session_fast_channel_unbind(FretContextPool *, FretContextHandle, FretSessionHandle, uint32_t lane);
/* Consumes dirty fast-channel lanes without entering layout or full-tree paint rebuilds.
 * Either out_changed_mask or out_changed_count may be NULL when not needed.
 */
FretStatus fret_session_fast_channel_tick(FretContextPool *, FretContextHandle, FretSessionHandle, uint64_t *out_changed_mask, uint32_t *out_changed_count);
FretStatus fret_session_pull_virtual_rows(FretContextPool *, FretContextHandle, FretSessionHandle, uint64_t first, uint32_t count, FretVirtualRows *);
/* Pulls and stages the requested visible band plus overscan for an authored one-dimensional
 * VirtualAdapter<String>. adapter_id names the extern used by the loop. The provider returns
 * the exact clipped band in source order with globally unique keys. Its state must serve the
 * requested version during the pull and any subsequent key queries. Lookup callbacks must be
 * thread-safe and remain live until session destruction. Match authored overscan and advance
 * revision on each change. Advance generation on provider replacement. The call stages the
 * initial window before App load and updates the retained adapter on a mounted App.
 */
FretStatus fret_session_set_virtual_window(FretContextPool *, FretContextHandle, FretSessionHandle, const FretVirtualWindowDesc *);
FretStatus fret_session_intern(FretContextPool *, FretContextHandle, FretSessionHandle, FretBytes, FretSymbolId *);
FretStatus fret_session_apply_patch(FretContextPool *, FretContextHandle, FretSessionHandle, FretBytes);
FretStatus fret_session_take_actions(FretContextPool *, FretContextHandle, FretSessionHandle, FretActionFrame *);
FretStatus fret_session_settle_receipt(FretContextPool *, FretContextHandle, FretSessionHandle, uint64_t receipt_id, uint32_t accepted, FretBytes message);
FretStatus fret_session_settle_edit(FretContextPool *, FretContextHandle, FretSessionHandle, uint64_t tx, uint32_t accepted, FretBytes message);

/* Single producer API. The writer may use these calls concurrently with the UI thread.
 * Begin returns an aligned, writable slot. Initialize every lane and end the reservation
 * with publish or discard. A full ring returns FRET_ERR_CAPACITY immediately.
 */
FretStatus fret_telemetry_begin_write(const FretTelemetryIngress *, FretTelemetryBuffer **);
FretStatus fret_telemetry_publish(const FretTelemetryIngress *);
FretStatus fret_telemetry_discard(const FretTelemetryIngress *);

/* Generalized single-producer fast-channel API. The designated writer may invoke these calls
 * concurrently with the UI thread without locking or allocating. Non-finite values and
 * out-of-range lanes are rejected atomically with FRET_ERR_INVALID_ARGUMENT.
 *
 * Component-count contract: write accepts count in 1..=4. On tick, each bound target consumes
 * its leading arity components (1 for rotation/opacity, 2 for translation/scale, 4 for colors
 * and custom material vec4), ignoring trailing components and deterministically skipping any
 * sample whose count is less than the bound target's arity.
 *
 * Rebind isolation: binding a lane to a new node or target snapshots the lane's sequence number
 * so pre-bind samples written for a previous binding are never replayed.
 *
 * Batch visibility: fret_fast_channel_write_batch guarantees atomic all-or-nothing input
 * validation and per-lane tear-free latest-wins publication, NOT cross-lane snapshot atomicity
 * across distinct lanes during a concurrent tick.
 */
uint32_t fret_fast_channel_lane_count(const FretFastChannelIngress *);
FretStatus fret_fast_channel_write(const FretFastChannelIngress *, uint32_t lane, const float *values, uint32_t count);
FretStatus fret_fast_channel_write_batch(const FretFastChannelIngress *, const FretFastChannelWrite *writes, size_t count);

#ifdef __cplusplus
}
#endif
#endif

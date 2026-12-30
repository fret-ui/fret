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

enum { FRET_CHAIN_SESSION_LIMITS = 1, FRET_CHAIN_ASSET_INPUT_ROLES = 2 };
enum { FRET_DIRECTION_LTR = 0, FRET_DIRECTION_RTL = 1 };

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
typedef struct FretAssetDesc {
    const FretChainedStruct *next_in_chain; /* Optional FretAssetInputRoles. */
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
    FRET_INPUT_POINTER = 1, FRET_INPUT_WHEEL = 2, FRET_INPUT_NAVIGATE = 3, FRET_INPUT_TEXT = 4
};
enum {
    FRET_POINTER_BUTTON_PRIMARY = 0, FRET_POINTER_BUTTON_SECONDARY = 1,
    FRET_POINTER_BUTTON_MIDDLE = 2, FRET_POINTER_BUTTON_BACK = 3, FRET_POINTER_BUTTON_FORWARD = 4
};
enum { FRET_INPUT_DEVICE_GAMEPAD = 0, FRET_INPUT_DEVICE_KEYBOARD = 1 };
enum {
    FRET_MOD_SHIFT = 1u << 0, FRET_MOD_CTRL = 1u << 1, FRET_MOD_ALT = 1u << 2,
    FRET_MOD_META = 1u << 3, FRET_MOD_CAPS_LOCK = 1u << 4, FRET_MOD_NUM_LOCK = 1u << 5
};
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
    uint32_t kind;       /* FRET_INPUT_POINTER, FRET_INPUT_WHEEL, FRET_INPUT_NAVIGATE, FRET_INPUT_TEXT. */
    uint32_t phase;      /* FRET_POINTER_* for FRET_INPUT_POINTER; 0 otherwise. */
    uint32_t button;     /* FRET_POINTER_BUTTON_* for pointer down/up; 0 otherwise. */
    uint32_t navigation; /* FRET_NAV_* for FRET_INPUT_NAVIGATE; 0 otherwise. */
    uint32_t device;     /* FRET_INPUT_DEVICE_* for FRET_INPUT_NAVIGATE; 0 otherwise. */
    uint32_t seat;       /* Host seat ID for FRET_INPUT_NAVIGATE; 0 otherwise. */
    uint32_t modifiers;  /* FRET_MOD_* bitmask for FRET_INPUT_WHEEL; 0 otherwise. */
    uint32_t reserved;   /* Must be 0. */
    float x;             /* Logical X coordinate for pointer/wheel; 0 otherwise. */
    float y;             /* Logical Y coordinate for pointer/wheel; 0 otherwise. */
    float dx;            /* Logical X delta for pointer move or wheel; 0 otherwise. */
    float dy;            /* Logical Y delta for pointer move or wheel; 0 otherwise. */
    FretTapeRange text;  /* UTF-8 byte slice in FretInputBatch.text_tape for FRET_INPUT_TEXT. */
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
FretStatus fret_session_frame(FretContextPool *, FretContextHandle, FretSessionHandle, const FretFrameDesc *, FretRenderPacket *);
/* Resolves an entry component's authored &handle without the & prefix, or a retained node key. */
FretStatus fret_session_find_node(FretContextPool *, FretContextHandle, FretSessionHandle, FretBytes, FretNodeHandle *);
FretStatus fret_session_hit_test(FretContextPool *, FretContextHandle, FretSessionHandle, float, float, FretNodeHandle *);
FretStatus fret_session_pointer(FretContextPool *, FretContextHandle, FretSessionHandle, uint32_t phase, float x, float y, float dx, float dy, uint32_t *consumed);
FretStatus fret_session_navigate(FretContextPool *, FretContextHandle, FretSessionHandle, uint32_t navigation, uint32_t seat, uint32_t *consumed);
FretStatus fret_session_text(FretContextPool *, FretContextHandle, FretSessionHandle, FretBytes, uint32_t *consumed);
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

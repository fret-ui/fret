use std::{
    fmt::Write,
    io::Write as _,
    mem::{align_of, offset_of, size_of},
    path::Path,
    process::{Command, Stdio},
};

use fret_ffi::*;

#[test]
fn c99_and_rust_agree_on_public_structs() {
    let mut c = String::from(
        r#"#include <stdio.h>
#include "fret.h"
#ifdef _WIN32
#include <fcntl.h>
#include <io.h>
#endif
int main(void) {
#ifdef _WIN32
    if (_setmode(_fileno(stdout), _O_BINARY) == -1) {
        return 1;
    }
#endif
    FretActionPod action = {0};
    action.revision = 123;
    if (fret_action_receipt_id(NULL) != 0 || fret_action_receipt_id(&action) != 0) {
        return 2;
    }
    action.flags = 2u;
    if (fret_action_receipt_id(&action) != 123) {
        return 3;
    }
"#,
    );
    let mut rust = String::new();
    macro_rules! layout {
        ($ty:ident, $($field:ident),* $(,)?) => {{
            let ty = stringify!($ty);
            writeln!(c, "typedef struct {{ char pad; {ty} value; }} Align{ty};").unwrap();
            writeln!(c, "printf(\"{ty} %zu %zu\\n\", sizeof({ty}), offsetof(Align{ty}, value));").unwrap();
            writeln!(rust, "{ty} {} {}", size_of::<$ty>(), align_of::<$ty>()).unwrap();
            $(
                let field = stringify!($field);
                writeln!(c, "printf(\"{field} %zu\\n\", offsetof({ty}, {field}));").unwrap();
                writeln!(rust, "{field} {}", offset_of!($ty, $field)).unwrap();
            )*
        }};
    }
    layout!(FretBytes, data, len);
    layout!(FretContextPool,);
    layout!(FretContextHandle, id);
    layout!(FretSessionHandle, id);
    layout!(FretNodeHandle, id);
    layout!(FretSymbolId, id);
    layout!(FretChainedStruct, s_type, next_in_chain);
    layout!(FretAllocator, alloc_fn, realloc_fn, free_fn, user_data);
    layout!(FretContextDesc, next_in_chain, allocator);
    layout!(
        FretSessionDesc,
        next_in_chain,
        width,
        height,
        scale,
        action_capacity,
        action_str_capacity,
        direction,
        rows
    );
    layout!(FretSessionLimits, chain, max_asset_bytes, max_virtual_rows);
    layout!(
        FretFrameDesc,
        next_in_chain,
        monotonic_ns,
        delta_seconds,
        width,
        height,
        scale
    );
    layout!(FretNameList, names, count);
    layout!(FretAssetInputRoles, chain, roles, count);
    layout!(FretInputRole, name, seat);
    layout!(FretSafeArea, left, right, top, bottom);
    layout!(
        FretSurfaceEnvironment,
        chain,
        safe_area,
        dpi,
        font_scale,
        hud_scale,
        keyboard_inset_bottom,
        hdr_headroom,
        sdr_white_scale,
        color_scheme,
        reduced_motion,
        high_contrast,
        reduced_transparency,
        pointer_coarse,
        reserved
    );
    layout!(FretTextureBinding, digest, texture_id, reserved);
    layout!(FretIconBinding, digest, svg_bytes);
    layout!(FretNamedIconBinding, name, svg_bytes);
    layout!(FretMaterialUniform, name, kind, offset, semantic, required);
    layout!(
        FretMaterialBinding,
        name,
        host_path,
        material_id,
        reserved,
        uniforms,
        uniform_count
    );
    layout!(
        FretAssetResources,
        chain,
        textures,
        texture_count,
        icons,
        icon_count,
        named_icons,
        named_icon_count,
        materials,
        material_count
    );
    layout!(
        FretImeQuery,
        active,
        purpose,
        clipped,
        has_marked_range,
        marked_start_utf16,
        marked_end_utf16,
        cursor_rect,
        node
    );
    layout!(FretWakeDemand, kind, reserved, deadline_ns);
    layout!(FretRect, x, y, width, height);
    layout!(FretDamageRegion, is_full, rect_count, rects);
    layout!(
        FretWorldSpaceDesc,
        chain,
        enabled,
        cull_face,
        pixels_per_unit,
        raster_scale,
        model_matrix
    );
    layout!(FretRay3, origin, dir);
    layout!(
        FretWorldHit,
        hit,
        front_facing,
        x,
        y,
        distance,
        reserved,
        node
    );
    layout!(
        FretWorldRayEvent,
        ray,
        ray_id,
        phase,
        button,
        modifiers,
        dx,
        dy,
        max_distance,
        reserved
    );
    layout!(
        FretKeyEvent,
        phase,
        key_code,
        physical_key,
        modifiers,
        repeat,
        reserved,
        text
    );
    layout!(FretTouchEvent, touch_id, phase, modifiers, x, y, dx, dy);
    layout!(
        FretAssetDesc,
        next_in_chain,
        bytes,
        entry_name,
        host_schema_hash,
        externs,
        actions
    );
    layout!(FretVirtualRow, key, label);
    layout!(FretVirtualRows, rows, count, reserved);
    layout!(FretVirtualSource, pull_fn, user_data, count);
    layout!(
        FretVirtualWindowDesc,
        next_in_chain,
        adapter_id,
        generation,
        revision,
        first,
        visible_count,
        overscan,
        row_height,
        key_at_fn,
        index_of_fn
    );
    layout!(FretTelemetryBuffer, translation);
    layout!(FretFastChannelDesc, next_in_chain, lane_count, reserved);
    layout!(
        FretFastChannelBindDesc,
        next_in_chain,
        lane,
        target,
        node,
        deadzone,
        reserved
    );
    layout!(FretFastChannelWrite, lane, count, values);
    layout!(FretA11yAlert, kind, reserved, text);
    layout!(FretA11yAlerts, alerts, count);
    layout!(FretTapeRange, offset, len);
    layout!(
        FretInputEvent,
        kind,
        phase,
        button,
        navigation,
        device,
        seat,
        modifiers,
        reserved,
        x,
        y,
        dx,
        dy,
        text
    );
    layout!(FretInputBatch, next_in_chain, events, count, text_tape);
    layout!(FretInputBatchResult, processed, consumed);
    layout!(FretValuePod, kind, bytes, reserved, bits);
    layout!(
        FretActionPod,
        kind,
        phase,
        mode,
        reason,
        cancel_reason,
        status,
        seat,
        channel,
        tx,
        source_identity,
        revision,
        name,
        payload,
        edit,
        source_kind,
        flags,
        point_bits
    );
    layout!(FretActionFrame, actions, count, action_str_tape);
    layout!(FretRange32, start, count);
    layout!(FretResourceRef, kind, id);
    layout!(
        FretAtlasOp,
        page,
        format,
        flags,
        row_pitch,
        page_extent,
        origin,
        extent,
        staging
    );
    layout!(
        FretTransientDesc,
        format,
        usage,
        origin,
        extent,
        first_pass_idx,
        last_pass_idx
    );
    layout!(
        FretPassDesc,
        kind,
        load,
        target,
        commands,
        copy_source,
        copy_source_origin,
        copy_target_origin,
        copy_extent
    );
    layout!(
        FretRenderCmd,
        kind,
        vertex_count,
        id,
        reserved,
        source,
        secondary_source,
        instances,
        payload,
        scissor
    );
    layout!(
        FretGpuInstance,
        bounds,
        color,
        uv,
        radii,
        transform_x,
        transform_y,
        params,
        refs
    );
    layout!(
        FretShaderGlobals,
        target_origin,
        inv_target_extent,
        scale,
        first_instance,
        auxiliary_base_word,
        texture_alpha_mode
    );
    layout!(
        FretRenderPacket,
        atlas_ops,
        atlas_op_count,
        transients,
        transient_count,
        passes,
        pass_count,
        instance_ssbo,
        commands,
        command_count,
        atlas_staging,
        material_payloads,
        auxiliary,
        target_extent,
        scale,
        reserved
    );
    layout!(FretShaderModule, code, vertex_entry, fragment_entry);
    macro_rules! constant {
        ($name:ident) => {{
            let name = stringify!($name);
            writeln!(c, "printf(\"{name} %u\\n\", (unsigned)({name}));").unwrap();
            writeln!(rust, "{name} {}", $name).unwrap();
        }};
    }
    constant!(FRET_CHAIN_SESSION_LIMITS);
    constant!(FRET_CHAIN_ASSET_INPUT_ROLES);
    constant!(FRET_CHAIN_SURFACE_ENVIRONMENT);
    constant!(FRET_CHAIN_ASSET_RESOURCES);
    constant!(FRET_CHAIN_WORLD_SPACE_3D);
    constant!(FRET_ATLAS_PRIVATE);
    constant!(FRET_ATLAS_RESET);
    constant!(FRET_FAST_CHANNEL_DEFAULT_LANES);
    constant!(FRET_FAST_CHANNEL_MAX_LANES);
    constant!(FRET_FAST_TARGET_TRANSLATION);
    constant!(FRET_FAST_TARGET_SCALE);
    constant!(FRET_FAST_TARGET_ROTATION);
    constant!(FRET_FAST_TARGET_OPACITY);
    constant!(FRET_FAST_TARGET_BACKGROUND_COLOR);
    constant!(FRET_FAST_TARGET_TEXT_COLOR);
    constant!(FRET_FAST_TARGET_BORDER_COLOR);
    constant!(FRET_FAST_TARGET_TINT);
    constant!(FRET_FAST_TARGET_MATERIAL_VEC4);
    constant!(FRET_INPUT_POINTER);
    constant!(FRET_INPUT_WHEEL);
    constant!(FRET_INPUT_NAVIGATE);
    constant!(FRET_INPUT_TEXT);
    constant!(FRET_INPUT_KEY);
    constant!(FRET_INPUT_TOUCH);
    constant!(FRET_INPUT_GAMEPAD_BUTTON);
    constant!(FRET_INPUT_GAMEPAD_AXIS);
    constant!(FRET_INPUT_IME_PREEDIT);
    constant!(FRET_KEY_DOWN);
    constant!(FRET_KEY_UP);
    constant!(FRET_TOUCH_START);
    constant!(FRET_TOUCH_MOVE);
    constant!(FRET_TOUCH_END);
    constant!(FRET_TOUCH_CANCEL);
    constant!(FRET_POINTER_BUTTON_PRIMARY);
    constant!(FRET_POINTER_BUTTON_SECONDARY);
    constant!(FRET_POINTER_BUTTON_MIDDLE);
    constant!(FRET_POINTER_BUTTON_BACK);
    constant!(FRET_POINTER_BUTTON_FORWARD);
    constant!(FRET_INPUT_DEVICE_GAMEPAD);
    constant!(FRET_INPUT_DEVICE_KEYBOARD);
    constant!(FRET_INPUT_DEVICE_MOUSE);
    constant!(FRET_INPUT_DEVICE_TOUCH);
    constant!(FRET_INPUT_DEVICE_STYLUS);
    constant!(FRET_INPUT_DEVICE_RAY_3D);
    constant!(FRET_MOD_SHIFT);
    constant!(FRET_MOD_CTRL);
    constant!(FRET_MOD_ALT);
    constant!(FRET_MOD_META);
    constant!(FRET_MOD_CAPS_LOCK);
    constant!(FRET_MOD_NUM_LOCK);
    constant!(FRET_KEY_CHARACTER);
    constant!(FRET_KEY_TAB);
    constant!(FRET_KEY_ENTER);
    constant!(FRET_KEY_ESCAPE);
    constant!(FRET_KEY_BACKSPACE);
    constant!(FRET_KEY_DELETE);
    constant!(FRET_KEY_ARROW_UP);
    constant!(FRET_KEY_ARROW_RIGHT);
    constant!(FRET_KEY_F1);
    constant!(FRET_KEY_F24);
    constant!(FRET_KEY_GAMEPAD_R3);
    constant!(FRET_GAMEPAD_BUTTON_SOUTH);
    constant!(FRET_GAMEPAD_BUTTON_R3);
    constant!(FRET_GAMEPAD_AXIS_LEFT_X);
    constant!(FRET_GAMEPAD_AXIS_R2);
    constant!(FRET_COLOR_SCHEME_UNSPECIFIED);
    constant!(FRET_COLOR_SCHEME_LIGHT);
    constant!(FRET_COLOR_SCHEME_DARK);
    constant!(FRET_REDUCED_MOTION_UNSPECIFIED);
    constant!(FRET_REDUCED_MOTION_NO_PREFERENCE);
    constant!(FRET_REDUCED_MOTION_REDUCE);
    constant!(FRET_UNIFORM_FLOAT);
    constant!(FRET_UNIFORM_U32);
    constant!(FRET_UNIFORM_SEMANTIC_LINEAR_RGBA);
    constant!(FRET_CURSOR_DEFAULT);
    constant!(FRET_CURSOR_POINTER);
    constant!(FRET_CURSOR_TEXT);
    constant!(FRET_CURSOR_ZOOM_OUT);
    constant!(FRET_POINTER_VERDICT_PASS_THROUGH);
    constant!(FRET_POINTER_VERDICT_HOVER_PASSIVE);
    constant!(FRET_POINTER_VERDICT_CAPTURED_INTERACTIVE);
    constant!(FRET_IME_PURPOSE_NORMAL);
    constant!(FRET_IME_PURPOSE_PASSWORD);
    constant!(FRET_IME_PURPOSE_SEARCH);
    constant!(FRET_WAKE_PARKED);
    constant!(FRET_WAKE_CONTINUOUS);
    constant!(FRET_WAKE_ONE_SHOT_DEADLINE);
    constant!(FRET_DAMAGE_MAX_RECTS);
    constant!(FRET_WORLD_CULL_NONE);
    constant!(FRET_WORLD_CULL_FRONT);
    constant!(FRET_WORLD_CULL_BACK);
    constant!(FRET_GLYPH_FAMILY_KBM);
    constant!(FRET_GLYPH_FAMILY_PLAYSTATION);
    constant!(FRET_GLYPH_FAMILY_TOUCH);
    c.push_str("return 0;\n}\n");

    let target = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!(
        "fret-abi-{}{}",
        std::process::id(),
        std::env::consts::EXE_SUFFIX,
    ));
    let include = Path::new(env!("CARGO_MANIFEST_DIR")).join("include");
    let mut cc = Command::new(std::env::var_os("CC").unwrap_or_else(|| "cc".into()))
        .args(["-std=c99", "-Wall", "-Wextra", "-Werror", "-I"])
        .arg(include)
        .args(["-x", "c", "-", "-o"])
        .arg(&target)
        .stdin(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("a host C99 compiler is required");
    cc.stdin.take().unwrap().write_all(c.as_bytes()).unwrap();
    let built = cc.wait_with_output().unwrap();
    assert!(
        built.status.success(),
        "{}",
        String::from_utf8_lossy(&built.stderr)
    );
    let measured = Command::new(&target).output();
    std::fs::remove_file(&target).unwrap();
    let measured = measured.unwrap();
    assert!(measured.status.success());
    assert_eq!(String::from_utf8(measured.stdout).unwrap(), rust);
}

#[test]
fn abi_v1_fixed_width_records() {
    assert_eq!(FRET_ABI_VERSION, 1);
    assert_eq!(FRET_DIRECTION_LTR, fret_core::Direction::Ltr as u32);
    assert_eq!(FRET_DIRECTION_RTL, fret_core::Direction::Rtl as u32);
    assert_eq!(size_of::<FretContextHandle>(), 8);
    assert_eq!(size_of::<FretSessionHandle>(), 8);
    assert_eq!(size_of::<FretNodeHandle>(), 8);
    assert_eq!(size_of::<FretSymbolId>(), 4);
    assert_eq!(size_of::<FretTelemetryBuffer>(), 64);
    assert_eq!(size_of::<FretFastChannelWrite>(), 24);
    assert_eq!(size_of::<FretInputEvent>(), 56);
    assert_eq!(offset_of!(FretInputEvent, x), 32);
    assert_eq!(offset_of!(FretInputEvent, text), 48);
    assert_eq!(FRET_FAST_CHANNEL_DEFAULT_LANES, 16);
    assert_eq!(FRET_FAST_CHANNEL_MAX_LANES, 64);
    assert_eq!(size_of::<FretAtlasOp>(), 48);
    assert_eq!(size_of::<FretTransientDesc>(), 32);
    assert_eq!(size_of::<FretPassDesc>(), 56);
    assert_eq!(size_of::<FretRenderCmd>(), 64);
    assert_eq!(size_of::<FretGpuInstance>(), 128);
    assert_eq!(offset_of!(FretGpuInstance, refs), 112);
    assert_eq!(size_of::<FretShaderGlobals>(), 32);
    assert_eq!(size_of::<FretValuePod>(), 24);
    assert_eq!(size_of::<FretActionPod>(), 128);
    assert_eq!(offset_of!(FretActionPod, tx), 32);
    assert_eq!(offset_of!(FretActionPod, payload), 64);
}

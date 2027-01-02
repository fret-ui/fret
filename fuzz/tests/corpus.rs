use fret_data::{SandboxLimit, ValidationKind};
use fret_fuzz::{
    MAX_FRETB_BYTES, MAX_INPUT_BYTES, a11y_actions, assert_diagnostics_equal, asset_uri,
    audit_draw_list_geometry, blueprint, compile_invariants, cpu_raster, data_patch, decode_fretb,
    devtools_draft_parser, editor_engine, expression, inspector_stateful, layout_bidi,
    lsp_incremental, patch_batch, sample_fretb, sample_fretb_layer_mutations, sample_fretpak,
    stateful_ui, stateful_ui_invariants, streaming_prefix, ttc_extract, ttc_extract_direct,
};
use fret_loader::LoadError;

mod vertical;

#[test]
fn blueprint_corpus() {
    for (seed, expected_components) in [
        (
            include_bytes!("../corpus/parse_blueprint/panel.fret").as_slice(),
            1,
        ),
        (
            include_bytes!("../corpus/parse_blueprint/trailing_operators.fret").as_slice(),
            1,
        ),
        (
            include_bytes!("../corpus/parse_blueprint/adr0029.fret").as_slice(),
            2,
        ),
    ] {
        let parsed = blueprint(seed).unwrap().unwrap();
        assert_eq!(
            parsed.declarations("component").count(),
            expected_components
        );
    }

    let truncated = include_bytes!("../corpus/parse_blueprint/truncated.fret");
    assert!(matches!(blueprint(truncated), Some(Err(_))));

    let late_modifier = include_bytes!("../corpus/parse_blueprint/late_self_modifier.fret");
    let error = blueprint(late_modifier).unwrap().unwrap_err();
    assert!(!error.to_string().is_empty());
}

#[test]
fn expression_corpus() {
    let arithmetic = include_bytes!("../corpus/parse_expr/arithmetic.txt");
    let conditional = include_bytes!("../corpus/parse_expr/conditional.txt");
    for seed in [arithmetic.as_slice(), conditional.as_slice()] {
        let parsed = expression(seed).unwrap().unwrap();
        assert!(parsed.is_ok());
    }

    let truncated = include_bytes!("../corpus/parse_expr/truncated.txt");
    assert!(matches!(expression(truncated), Some(Err(_))));
}

#[test]
fn streaming_prefix_corpus_and_prng_byte_sweep() {
    let live = include_bytes!("../corpus/streaming_prefix/live_prose.fret");
    let format = include_bytes!("../corpus/streaming_prefix/nested_format.fret");
    let directive = include_bytes!("../corpus/streaming_prefix/partial_directive.fret");
    let mut prefixes = 0;
    let mut sweep = |input: &[u8]| {
        for cut in 0..=input.len() {
            assert!(streaming_prefix(&input[..cut]).is_some());
            prefixes += 1;
        }
    };
    for seed in [live.as_slice(), format.as_slice(), directive.as_slice()] {
        sweep(seed);
    }

    let live = streaming_prefix(live).unwrap();
    assert!(live.trailing_text_streaming);
    assert!(live.source.contains("text(\"Live text \""));
    let format = streaming_prefix(format).unwrap();
    assert!(format.trailing_text_streaming && format.truncated_tail);
    assert!(!format.source.contains("lookup"));
    let directive = streaming_prefix(directive).unwrap();
    assert!(directive.source.contains("text(\"retained\")"));

    let mut state = 0x5631_5eed_cafe_babe_u64;
    for _ in 0..24 {
        let mut raw = b"@fret(1)\nexport component Main() { text(\"".to_vec();
        let mut grammar = b"@fret(1)\nexport component Main() { col { text(\"kept\"); ".to_vec();
        let fragments: &[&[u8]] = &[
            b"text(",
            b"row(gap: ",
            b"1dp",
            b"f\"{",
            "世界🌍".as_bytes(),
            b"\"",
            b"]",
            b"}",
            b"/*",
            b"\\u{",
            b"// tail\r\n",
            b"on click => ",
        ];
        for _ in 0..16 {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            raw.push((state >> 56) as u8);
            grammar.extend_from_slice(fragments[((state >> 48) as usize) % fragments.len()]);
        }
        sweep(&raw);
        sweep(&grammar);
    }
    eprintln!("checked {prefixes} streaming byte prefixes");
}

#[test]
fn streaming_prefix_truncations_respect_linear_scan_budgets() {
    const HEAD: &str = "@fret(1)\nexport component Main() { col { text(\"kept\"); ";
    assert!(streaming_prefix(&[b'x'; MAX_INPUT_BYTES + 1]).is_none());
    for n in [16, 64, 256] {
        let wide = format!("{HEAD}{}row(w: [1, (2 +", "frame; ".repeat(n));
        let prepared = streaming_prefix(wide.as_bytes()).unwrap();
        assert!(prepared.truncated_tail);
        assert_eq!(
            prepared
                .open_spans
                .iter()
                .filter(|span| span.closed)
                .count(),
            n + 1
        );
        assert!(prepared.stats.scanned_bytes >= wide.len());
        assert!(prepared.stats.metadata_elements >= n);
        for truncated in [
            format!("{HEAD}{}", "row {".repeat(n)),
            format!("{HEAD}row(w: {}", "[".repeat(n)),
            format!("{HEAD}{}", "/*".repeat(n)),
            format!("{HEAD}text(f\"{}{{unknown(", "{{braces}}".repeat(n)),
            format!("{HEAD}text(r###\"{}", "text{}[]".repeat(n)),
        ] {
            let prepared = streaming_prefix(truncated.as_bytes()).unwrap();
            assert!(prepared.stats.scanned_bytes >= truncated.len());
        }
    }
}

#[test]
fn patch_corpus() {
    let update = include_bytes!("../corpus/patch_ops/update.json");
    patch_batch(update).unwrap().unwrap();

    let disallowed_tag = include_bytes!("../corpus/patch_ops/disallowed_tag.json");
    let issues = patch_batch(disallowed_tag).unwrap().unwrap_err();
    assert_eq!(*issues[0].kind(), ValidationKind::Tag, "{issues:?}");

    let batch_limit = include_bytes!("../corpus/patch_ops/batch_limit.json");
    let issues = patch_batch(batch_limit).unwrap().unwrap_err();
    assert_eq!(
        *issues[0].kind(),
        ValidationKind::Limit(SandboxLimit::PatchOpsPerBatch),
    );

    let unknown_op = include_bytes!("../corpus/patch_ops/unknown_op.json");
    assert!(patch_batch(unknown_op).is_none());
}

#[test]
fn asset_uri_corpus() {
    let local = include_bytes!("../corpus/asset_uri/local.txt");
    let local = asset_uri(local).unwrap().unwrap();
    assert_eq!(local.as_str(), "art/icons/ready.png");
    assert_eq!(local.package_id(), None);
    assert_eq!(local.scheme(), None);

    let package = include_bytes!("../corpus/asset_uri/package.txt");
    let package = asset_uri(package).unwrap().unwrap();
    assert_eq!(package.package_id(), Some("@sample/ui"));
    assert_eq!(package.rel_path(), "icon.png");

    let scheme = include_bytes!("../corpus/asset_uri/scheme.txt");
    let scheme = asset_uri(scheme).unwrap().unwrap();
    assert_eq!(scheme.scheme(), Some("atlas"));
    assert_eq!(scheme.scheme_path(), Some("preview/icons/ready.png"));

    let missing_path = include_bytes!("../corpus/asset_uri/missing_path.txt");
    assert!(matches!(asset_uri(missing_path), Some(Err(_))));
}

#[test]
fn input_bounds() {
    let over_limit = [b'a'; MAX_INPUT_BYTES + 1];
    for seed in [over_limit.as_slice(), &[0xff]] {
        assert!(blueprint(seed).is_none());
        assert!(expression(seed).is_none());
        assert!(patch_batch(seed).is_none());
        assert!(asset_uri(seed).is_none());
    }
}

#[test]
fn stateful_ime_rebind_replays_with_a_pending_host_write() {
    use fret_test::stateful::UiOp::*;

    let (ops, observed) = stateful_ui(include_bytes!("../corpus/stateful_ui/ime-rebind-receipt"));
    assert_eq!(
        ops,
        [
            TypeNumber(70),
            SubmitNumber,
            RenameRow(0),
            ImePreedit,
            TreeScroll(32),
            OpenLayer {
                hide_when_detached: true,
                autofocus: false
            },
            DeleteAnchor,
            Patch {
                width: 78,
                reject: true
            },
            LayoutStyle(78),
            WriteNumber(19),
            Frame,
            AckNumber(42),
            EchoNumber,
            ImeCommit,
        ]
    );
    assert!(observed.awaiting_receipt(), "{observed:?}");
    assert_eq!(observed.delayed_receipts(), 1);
    assert!(
        observed.ime_preedit() && observed.ime_row_reuse() && observed.ime_committed(),
        "{observed:?}"
    );
    assert_eq!(observed.overlay_anchor_retirements(), 1);
    assert_eq!(observed.rejected_patches(), 1);
    assert!(observed.rejected_patch_with_preedit(), "{observed:?}");
}

#[test]
fn virtual_rows_preserve_anchors_pins_and_focus_requests() {
    let (_, observed) = stateful_ui(include_bytes!(
        "../corpus/stateful_ui/virtual-anchors-and-cancel"
    ));
    assert_eq!(observed.preserved_list_anchors(), 3);
    assert!(observed.offscreen_list_pin(), "{observed:?}");
    assert_eq!(observed.pending_offscreen_focus(), 2);
    assert_eq!(observed.cancelled_offscreen_focus(), 1);
    assert_eq!(observed.revealed_offscreen_focus(), 1);

    let (_, observed) = stateful_ui(include_bytes!(
        "../corpus/stateful_ui/virtual-cancel-default"
    ));
    assert_eq!(observed.pending_offscreen_focus(), 1);
    assert_eq!(observed.cancelled_offscreen_focus(), 1);
}

#[test]
fn ime_cancellation_clears_a_live_preedit() {
    let (_, observed) = stateful_ui(include_bytes!("../corpus/stateful_ui/ime-cancel"));
    assert!(
        observed.ime_preedit() && observed.ime_cancelled(),
        "{observed:?}"
    );
}

#[test]
fn controlled_receipts_settle_pending_numeric_edits() {
    let (_, observed) = stateful_ui(include_bytes!("../corpus/stateful_ui/controlled-receipts"));
    assert!(observed.awaiting_receipt(), "{observed:?}");
    assert_eq!(observed.immediate_receipts(), 1);
    assert_eq!(observed.delayed_receipts(), 1);
    assert_eq!(observed.rejected_receipts(), 2);
    assert!(observed.stale_receipt_during_edit(), "{observed:?}");
    assert_eq!(observed.rejected_patches(), 1);
}

#[test]
fn overlay_anchor_policies_survive_retirement_and_removal_storms() {
    let (_, observed) = stateful_ui(include_bytes!(
        "../corpus/stateful_ui/overlay-policies-and-churn"
    ));
    assert_eq!(observed.clipped_anchors(), 2);
    assert_eq!(observed.detached_anchors(), 2);
    assert_eq!(observed.overlay_anchor_retirements(), 2);
    assert!(observed.removal_storm(), "{observed:?}");
}

#[test]
fn anchor_matched_overlay_reflows_with_its_anchor() {
    let (_, observed) = stateful_ui(include_bytes!("../corpus/stateful_ui/overlay-anchor-width"));
    assert_eq!(observed.overlay_anchor_width_resizes(), 2);
}

#[test]
fn gesture_storms_settle_each_edit_once_and_retire_stale_leases() {
    use fret_test::stateful::UiOp::GestureStorm;

    let (ops, observed) = stateful_ui(include_bytes!("../corpus/stateful_ui/gesture-storms"));
    assert_eq!(
        ops,
        [
            GestureStorm(0),
            GestureStorm(1),
            GestureStorm(2),
            GestureStorm(3)
        ]
    );
    assert_eq!(observed.gesture_storms(), 4);
    assert_eq!(observed.gesture_winners(), 4);
    assert_eq!(observed.edit_begins(), 4);
    assert_eq!(observed.edit_commits(), 2);
    assert_eq!(observed.edit_cancels(), 2);
    assert_eq!(observed.retired_edit_occupants(), 2);
}

#[test]
fn seat_storms_preserve_four_seat_isolation_and_disconnects() {
    let (_, observed) = stateful_ui(include_bytes!("../corpus/stateful_ui/seat-storms"));
    assert_eq!(observed.seat_storms(), 6, "{observed:?}");
    assert!(observed.seat_disconnects() >= 4, "{observed:?}");
}

#[test]
fn mid_drag_reload_and_escape_cancel_cleanly_roll_back_leases() {
    let (_, observed) = stateful_ui(include_bytes!("../corpus/stateful_ui/drag-reload-escape"));
    assert_eq!(observed.drag_reload_escapes(), 4, "{observed:?}");
    assert_eq!(observed.edit_begins(), 4, "{observed:?}");
    assert_eq!(observed.edit_commits(), 0, "{observed:?}");
    assert_eq!(observed.edit_cancels(), 4, "{observed:?}");
}

#[test]
fn virtual_filter_cycles_preserve_scroll_anchor_and_pins() {
    let (_, observed) = stateful_ui(include_bytes!("../corpus/stateful_ui/virtual-filter-cycle"));
    assert_eq!(observed.virtual_filter_cycles(), 3, "{observed:?}");
    assert!(observed.offscreen_list_pin(), "{observed:?}");
}

#[test]
fn live_preference_toggles_preserve_open_overlay_invariants() {
    let (_, observed) = stateful_ui(include_bytes!(
        "../corpus/stateful_ui/preferences-mid-overlay"
    ));
    assert_eq!(observed.preference_toggles(), 4, "{observed:?}");
    assert_eq!(
        observed.preference_toggles_with_overlay(),
        4,
        "{observed:?}"
    );
    assert_eq!(observed.overlay_anchor_retirements(), 1, "{observed:?}");
}

#[test]
fn ime_preedit_survives_external_replacement_and_recovers_on_cancel() {
    let (_, observed) = stateful_ui(include_bytes!("../corpus/stateful_ui/ime-external-replace"));
    assert_eq!(observed.ime_external_replaces(), 2, "{observed:?}");
    assert_eq!(observed.immediate_receipts(), 1, "{observed:?}");
}

#[test]
fn accesskit_roundtrips_drive_focus_and_numeric_settlement() {
    assert_eq!(stateful_ui(&[43, 0]).1.accesskit_actions(), 1, "prefix 1");
    assert_eq!(
        stateful_ui(&[43, 0, 43, 2]).1.accesskit_actions(),
        2,
        "prefix 2"
    );
    assert_eq!(
        stateful_ui(&[43, 0, 43, 2, 43, 3]).1.accesskit_actions(),
        3,
        "prefix 3"
    );
    assert_eq!(
        stateful_ui(&[43, 0, 43, 2, 43, 3, 43, 4])
            .1
            .accesskit_actions(),
        4,
        "prefix 4"
    );
    let (_, observed) = stateful_ui(include_bytes!("../corpus/stateful_ui/accesskit-roundtrip"));
    assert_eq!(observed.accesskit_actions(), 5, "{observed:?}");
}

#[test]
fn caption_and_authored_controls_reach_their_committed_states() {
    use fret_test::stateful::UiOp::*;

    let (ops, observed) = stateful_ui(include_bytes!("../corpus/stateful_ui/authored-controls"));
    assert_eq!(
        ops,
        [
            WriteCaption(2),
            PinInput(0),
            Tabs(0),
            HoldButton(0),
            HoldButton(3)
        ]
    );
    assert_eq!(observed.caption_updates(), 1);
    assert_eq!(observed.pin_submissions(), 1);
    assert_eq!(observed.tab_selections(), 1);
    assert_eq!(observed.hold_completions(), 1);
    assert_eq!(observed.hold_cancellations(), 1);
}

#[test]
fn virtual_accesskit_seed_checks_deadlines_and_reveals_a_live_row() {
    let (ops, observed) = stateful_ui(include_bytes!("../corpus/stateful_ui/virtual-accesskit"));
    assert_eq!(ops, [fret_test::stateful::UiOp::VirtualAccessKit(0)]);
    assert_eq!(observed.virtual_accesskit_reveals(), 1);
}

#[test]
fn virtual_palette_executes_the_live_result_after_query_readback() {
    let (_, observed) = stateful_ui(include_bytes!("../corpus/stateful_ui/palette-readback"));
    assert_eq!(observed.palette_pending_reveals(), 3, "{observed:?}");
    assert_eq!(observed.palette_blocked_enters(), 1, "{observed:?}");
    assert_eq!(observed.palette_query_reranks(), 1, "{observed:?}");
    assert_eq!(observed.palette_reconciled_reveals(), 1, "{observed:?}");
    assert_eq!(observed.palette_executions(), 1, "{observed:?}");
}

#[test]
fn palette_interleaving_probe() {
    use fret_test::stateful::{UiOp, run_ops};

    let mut state = 729_143_u64;
    for _ in 0..64 {
        let mut ops = vec![UiOp::Palette(0)];
        ops.extend((0..40).map(|_| {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1);
            UiOp::Palette((state >> 32) as u8)
        }));
        if let Err(error) = std::panic::catch_unwind(|| run_ops(&ops)) {
            eprintln!("{ops:?}");
            std::panic::resume_unwind(error);
        }
    }
}

#[test]
fn pooled_tree_drag_retires_the_source_before_stale_pointer_delivery() {
    use fret_test::stateful::UiOp::TreeRowDrag;

    let (ops, observed) = stateful_ui(include_bytes!("../corpus/stateful_ui/pooled-tree-drag"));
    assert_eq!(
        ops,
        [
            TreeRowDrag(0),
            TreeRowDrag(1),
            TreeRowDrag(7),
            TreeRowDrag(13),
            TreeRowDrag(19)
        ]
    );
    assert_eq!(observed.tree_drag_drops(), 1, "{observed:?}");
    assert_eq!(observed.tree_drag_concurrent_seats(), 5, "{observed:?}");
    assert_eq!(observed.tree_drag_invalidations(), 4, "{observed:?}");
    assert_eq!(observed.tree_drag_slot_reuses(), 2, "{observed:?}");
    assert_eq!(observed.tree_drag_stale_samples(), 12, "{observed:?}");
}

#[test]
fn t1_stateful_expansion_seeds_replay_cleanly() {
    let (_, menu) = stateful_ui(include_bytes!("../corpus/stateful_ui/menu-corridor-chaos"));
    assert_eq!(menu.menu_hover_switches(), 1);
    assert_eq!(menu.menu_corridor_wheels(), 1);
    assert_eq!(menu.menu_context_reopens(), 1);
    assert_eq!(menu.menu_reloads(), 1);

    let (_, hover_toast) = stateful_ui(include_bytes!(
        "../corpus/stateful_ui/hover-toast-lifecycle"
    ));
    assert_eq!(hover_toast.hover_seat_retirements(), 1);
    assert_eq!(hover_toast.hover_warm_reopens(), 1);
    assert_eq!(hover_toast.toast_timer_resumes(), 1);
    assert_eq!(hover_toast.toast_swipe_dismissals(), 1);
    assert_eq!(hover_toast.toast_slot_reuses(), 1);

    let (_, gesture) = stateful_ui(include_bytes!(
        "../corpus/stateful_ui/nested-drawer-carousel-gestures"
    ));
    assert_eq!(gesture.gesture_nest_carousel_wins(), 6);
    assert_eq!(gesture.gesture_nest_drawer_wins(), 4);
    assert_eq!(gesture.gesture_nest_scroll_wins(), 2);
    assert_eq!(gesture.gesture_nest_cancels(), 4);

    let (_, form_range) = stateful_ui(include_bytes!(
        "../corpus/stateful_ui/form-submit-and-range-bounds"
    ));
    assert_eq!(form_range.form_validation_receipts(), 8);
    assert_eq!(form_range.form_submit_acks(), 1);
    assert_eq!(form_range.form_submit_rejections(), 1);
    assert_eq!(form_range.form_submit_retirements(), 2);
    assert_eq!(form_range.range_commits(), 12);
    assert_eq!(form_range.range_cancels(), 4);

    let (_, game) = stateful_ui(include_bytes!(
        "../corpus/stateful_ui/game-seat-slot-radial-capture"
    ));
    assert_eq!(game.game_seat_retirements(), 8);
    assert_eq!(game.game_slot_transfers(), 4);
    assert_eq!(game.game_radial_selections(), 4);
    assert_eq!(game.game_capture_bindings(), 4);
}

#[test]
fn vertical_kit_corpus() {
    for seed in [
        b"\x00\x08",
        b"\x01\xff",
        b"\x02\x01",
        b"\x03\x01",
        b"\x04\x04",
        b"\x05\x02",
        b"\x06\x01",
        b"\x07\x01",
        b"\x08\x01",
        b"\x09\x01",
    ] {
        vertical::replay(seed);
    }
}

#[test]
fn vertical_kit_prng_sweep_covers_all_kits() {
    let mut state = 0x7e27_1ca1_5eed_4242u64;
    for kit in 0..10u8 {
        let rounds = if kit <= 2 || kit >= 8 { 4 } else { 16 };
        for _ in 0..rounds {
            let mut buf = Vec::with_capacity(96);
            for _ in 0..96 {
                state = state
                    .wrapping_mul(6_364_136_223_846_793_005)
                    .wrapping_add(1_442_695_040_888_963_407);
                buf.push((state >> 56) as u8);
            }
            vertical::replay_stream(kit, &buf);
        }
    }
}

#[test]
fn decode_fretb_corpus_and_mutations() {
    // Valid ABI v1 .fretb and .fretpak containers must verify cleanly.
    let bundle = sample_fretb();
    let pak = sample_fretpak();
    assert!(decode_fretb(bundle).unwrap().is_ok());
    assert!(decode_fretb(pak).unwrap().is_ok());

    // Over-limit inputs are bounded without panicking.
    let oversized = vec![0x46u8; MAX_FRETB_BYTES + 1];
    assert!(decode_fretb(&oversized).is_none());

    // Seed files (bad magic, truncated header, tampered payload) must cleanly reject.
    for seed in [
        include_bytes!("../corpus/decode_fretb/bad_magic.bin").as_slice(),
        include_bytes!("../corpus/decode_fretb/truncated_header.bin").as_slice(),
        include_bytes!("../corpus/decode_fretb/tampered_json.bin").as_slice(),
    ] {
        assert!(matches!(decode_fretb(seed), Some(Err(_))));
    }

    // Structured layer-by-layer ABI v1 .fretb & .fretpak mutations with repaired BLAKE3_128
    // digests verify that each internal verifier stage is reached and cleanly rejected.
    for (name, bytes) in sample_fretb_layer_mutations() {
        let err = decode_fretb(&bytes)
            .expect("structured mutation fits within MAX_FRETB_BYTES")
            .expect_err("structured mutation must be rejected");
        match name {
            "bad_magic" | "bad_digest" | "bad_header_padding" | "bad_section_dir"
            | "bad_fretpak_digest" => {
                assert_eq!(err, LoadError::InvalidHeaderOrDigest, "{name}: {err:?}");
            }
            "stale_abi" => assert_eq!(err, LoadError::IncompatibleAbiFingerprint),
            "bad_binding_hash" => {
                assert_eq!(err, LoadError::BindingOrVersionMismatch, "{name}: {err:?}");
            }
            _ => {
                let _ = err;
            }
        }
    }

    // Systematic truncation and bit-flip sweep across real ABI v1 .fretb and .fretpak containers.
    for container in [bundle, pak] {
        for cut in [
            0usize,
            1,
            4,
            8,
            16,
            32,
            48,
            container.len() / 2,
            container.len().saturating_sub(1),
        ] {
            assert!(matches!(decode_fretb(&container[..cut]), Some(Err(_))));
        }
        let step = (container.len() / 32).max(1);
        for idx in (0..container.len()).step_by(step) {
            let mut flipped = container.to_vec();
            flipped[idx] ^= 0x55;
            assert!(
                matches!(decode_fretb(&flipped), Some(Err(_))),
                "bit-flipped ABI v1 container at byte {idx} must be rejected",
            );
        }
    }
}

#[test]
fn layout_bidi_corpus_and_prng_sweep() {
    let over_limit = vec![0x2au8; MAX_INPUT_BYTES + 1];
    assert!(layout_bidi(&over_limit).is_none());
    assert!(layout_bidi(&[]).is_none());

    for seed in [
        include_bytes!("../corpus/layout_bidi/extreme_nan_inf.bin").as_slice(),
        include_bytes!("../corpus/layout_bidi/rtl_bidi_ime.bin").as_slice(),
        include_bytes!("../corpus/layout_bidi/deep_nested_scroll.bin").as_slice(),
    ] {
        let report = layout_bidi(seed).expect("seed must produce a layout report");
        assert!(report.nodes >= 4);
        assert!(report.layout_passes >= 2);
    }

    let ime_report = layout_bidi(include_bytes!("../corpus/layout_bidi/rtl_bidi_ime.bin"))
        .expect("rtl_bidi_ime seed must produce a layout report");
    assert!(
        ime_report.editors >= 1,
        "rtl_bidi_ime seed must mount at least one text editor: {ime_report:?}",
    );
    assert!(
        ime_report.ime_preedits >= 1 && ime_report.ime_commits >= 1,
        "rtl_bidi_ime seed must execute real IME preedit and commit transitions: {ime_report:?}",
    );

    // 48 deterministic pseudo-random torture streams covering NaN/Inf/RTL/IME/ZWJ.
    let mut state = 0x5eed_cafe_1234_5678u64;
    for _ in 0..48 {
        let mut buf = Vec::with_capacity(96);
        for _ in 0..96 {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            buf.push((state >> 56) as u8);
        }
        let report = layout_bidi(&buf).expect("prng buffer must run cleanly");
        assert!(report.layout_passes >= 2);
    }
}

#[test]
fn cpu_raster_corpus_and_recovery_sweep() {
    let over_limit = vec![0x11u8; MAX_INPUT_BYTES + 1];
    assert!(cpu_raster(&over_limit).is_none());
    assert!(cpu_raster(&[]).is_none());

    let balanced = cpu_raster(include_bytes!("../corpus/cpu_raster/balanced_layers.bin"))
        .expect("balanced seed runs");
    assert!(balanced.accepted, "{balanced:?}");
    assert!(balanced.recovery_pixels >= 12 * 12);

    let unbalanced = cpu_raster(include_bytes!(
        "../corpus/cpu_raster/unbalanced_recovery.bin"
    ))
    .expect("unbalanced seed runs");
    assert!(unbalanced.invalid_draw_list, "{unbalanced:?}");
    assert!(unbalanced.recovery_pixels >= 12 * 12);

    let extreme = cpu_raster(include_bytes!("../corpus/cpu_raster/extreme_nan_blur.bin"))
        .expect("extreme seed runs");
    assert!(extreme.recovery_pixels >= 12 * 12);

    let mut state = 0xcafe_babe_9876_5432u64;
    for _ in 0..64 {
        let mut buf = Vec::with_capacity(80);
        for _ in 0..80 {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            buf.push((state >> 56) as u8);
        }
        let report = cpu_raster(&buf).expect("prng cpu_raster buffer runs");
        assert!(report.recovery_pixels >= 12 * 12);
    }
}

#[test]
fn a11y_actions_corpus_and_prng_sweep() {
    let over_limit = vec![0x22u8; MAX_INPUT_BYTES + 1];
    assert!(a11y_actions(&over_limit).is_none());
    assert!(a11y_actions(&[]).is_none());

    let modal = a11y_actions(include_bytes!("../corpus/a11y_actions/modal_occlusion.bin"))
        .expect("modal_occlusion seed runs");
    assert!(modal.modal_toggles >= 2, "{modal:?}");
    assert!(modal.actions >= 4, "{modal:?}");

    let rels = a11y_actions(include_bytes!(
        "../corpus/a11y_actions/relations_virtual_actions.bin"
    ))
    .expect("relations seed runs");
    assert!(rels.updates >= 2 && rels.actions >= 3, "{rels:?}");

    let stale = a11y_actions(include_bytes!(
        "../corpus/a11y_actions/stale_removed_targets.bin"
    ))
    .expect("stale seed runs");
    assert!(stale.actions >= 4, "{stale:?}");

    let mut state = 0xa117_0001_55aa_ff00u64;
    for _ in 0..48 {
        let mut buf = Vec::with_capacity(64);
        for _ in 0..64 {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            buf.push((state >> 56) as u8);
        }
        let report = a11y_actions(&buf).expect("prng a11y buffer runs");
        assert!(report.updates >= 1);
    }
}

#[test]
fn data_patch_corpus_and_rollback_sweep() {
    let over_limit = vec![0x33u8; MAX_INPUT_BYTES + 1];
    assert!(data_patch(&over_limit).is_none());
    assert!(data_patch(&[]).is_none());

    let rollback = data_patch(include_bytes!("../corpus/data_patch/reactive_rollback.bin"))
        .expect("reactive_rollback seed runs");
    assert!(rollback.patches_accepted >= 1, "{rollback:?}");
    assert!(rollback.patches_rolled_back >= 2, "{rollback:?}");

    let schema = data_patch(include_bytes!(
        "../corpus/data_patch/list_record_schema.bin"
    ))
    .expect("list_record_schema seed runs");
    assert!(schema.rejected_writes >= 4, "{schema:?}");

    let ingress = data_patch(include_bytes!(
        "../corpus/data_patch/ingress_and_faults.bin"
    ))
    .expect("ingress_and_faults seed runs");
    assert!(ingress.ingress_drains >= 2, "{ingress:?}");

    let mut state = 0xda7a_7a7c_0123_4567u64;
    for _ in 0..48 {
        let mut buf = Vec::with_capacity(64);
        for _ in 0..64 {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            buf.push((state >> 56) as u8);
        }
        let report = data_patch(&buf).expect("prng data_patch buffer runs");
        assert!(
            report.writes
                + report.patches_accepted
                + report.patches_rolled_back
                + report.ingress_drains
                >= 1
        );
    }
}

#[test]
fn lsp_incremental_corpus_and_utf16_sweep() {
    let over_limit = vec![0x44u8; MAX_INPUT_BYTES + 1];
    assert!(lsp_incremental(&over_limit).is_none());
    assert!(lsp_incremental(&[]).is_none());

    for seed in [
        include_bytes!("../corpus/lsp_incremental/utf16_surrogates_crlf.bin").as_slice(),
        include_bytes!("../corpus/lsp_incremental/syntax_recovery_churn.bin").as_slice(),
        include_bytes!("../corpus/lsp_incremental/tokens_and_selectors.bin").as_slice(),
    ] {
        let report = lsp_incremental(seed).expect("lsp_incremental seed runs");
        assert!(report.edits_applied >= 3, "{report:?}");
        assert!(report.tooling_probes >= 1, "{report:?}");
    }

    let mut state = 0x15a7_f00d_dead_beefu64;
    for _ in 0..48 {
        let mut buf = Vec::with_capacity(64);
        for _ in 0..64 {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            buf.push((state >> 56) as u8);
        }
        let report = lsp_incremental(&buf).expect("prng lsp_incremental buffer runs");
        assert!(report.edits_applied >= 1);
    }
}

#[path = "../fuzz_targets/navigation_stack.rs"]
mod navigation_stack;

#[test]
fn navigation_stack_corpus_and_byte_sweep() {
    for seed in [
        include_bytes!("../corpus/navigation_stack/renew").as_slice(),
        include_bytes!("../corpus/navigation_stack/undo"),
        include_bytes!("../corpus/navigation_stack/budget"),
        include_bytes!("../corpus/navigation_stack/history"),
    ] {
        for end in 0..=seed.len() {
            navigation_stack::replay(&seed[..end]);
        }
    }
    for seed in 1..=32_u64 {
        let mut state = seed;
        let stream: [u8; 512] = std::array::from_fn(|_| {
            state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
            (state >> 56) as u8
        });
        navigation_stack::replay(&stream);
    }
}

#[test]
fn editor_engine_corpus_and_differential_sweep() {
    let over_limit = vec![0x2au8; MAX_INPUT_BYTES + 1];
    assert!(editor_engine(&over_limit).is_none());
    assert!(editor_engine(&[]).is_none());

    let mut total_clipped = 0usize;
    let mut total_whole_word = 0usize;
    let mut total_non_empty_replaces = 0usize;
    let mut total_budget_rejections = 0usize;
    for seed in [
        include_bytes!("../corpus/editor_engine/crlf_regex_preedit.bin").as_slice(),
        include_bytes!("../corpus/editor_engine/undo_redo_and_replace.bin").as_slice(),
        include_bytes!("../corpus/editor_engine/unicode_and_anchors.bin").as_slice(),
    ] {
        let report = editor_engine(seed).expect("editor_engine seed runs");
        assert!(report.max_leaf_count >= 3, "{report:?}");
        assert!(
            report.edits_applied + report.regex_scans + report.preedit_projections >= 3,
            "{report:?}"
        );
        total_clipped += report.clipped_projections;
        total_whole_word += report.whole_word_checks;
        total_non_empty_replaces += report.non_empty_replaces;
        total_budget_rejections += report.budget_rejections;
    }
    assert!(
        total_clipped >= 1,
        "seeds must exercise clipped projections"
    );
    assert!(
        total_whole_word >= 1,
        "seeds must exercise whole_word checks"
    );
    assert!(
        total_non_empty_replaces >= 1,
        "seeds must exercise non-empty replace_all"
    );
    assert!(
        total_budget_rejections >= 1,
        "seeds must exercise replace_all budget rejection"
    );

    let mut state = 0xed17_02c0_ffee_9500u64;
    for _ in 0..32 {
        let mut buf = Vec::with_capacity(64);
        for _ in 0..64 {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            buf.push((state >> 56) as u8);
        }
        let report = editor_engine(&buf).expect("prng editor_engine stream runs");
        assert!(report.max_leaf_count >= 3);
        assert!(
            report.edits_applied
                + report.regex_scans
                + report.literal_scans
                + report.preedit_projections
                + report.replace_alls
                >= 1
        );
    }
}

#[test]
fn editor_core_multileaf_differential_replay() {
    use fret_fuzz::editor_core;
    assert!(editor_core(&[]).is_none());
    assert!(editor_core(&vec![0; MAX_INPUT_BYTES + 1]).is_none());
    for seed in [
        include_bytes!("../corpus/editor_core/mixed_endings.bin"),
        include_bytes!("../corpus/editor_core/nested_views.bin"),
        include_bytes!("../corpus/editor_core/unicode_search.bin"),
    ] {
        let r = editor_core(seed).unwrap();
        assert!(r.leaves >= 3 && r.edits == 24 && r.yields > 1, "{r:?}");
    }
    let mut state = 0x184c25a3u64;
    for i in 0..27 {
        let mut data: [u8; 48] = std::array::from_fn(|_| {
            state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
            (state >> 56) as u8
        });
        data[0] = i;
        let r = editor_core(&data).unwrap();
        assert!(r.leaves >= 3 && r.edits > 0 && r.yields > 0);
    }
}

#[test]
fn compile_invariants_diagnostic_comparator_rejects_order_message_and_related_diffs() {
    use fret_compiler::{CompilerDiagnostic, RelatedSpan};

    let d_a = CompilerDiagnostic::error("E205", "app/src/main.fret", Some((0, 4)), "type mismatch");
    let d_b = CompilerDiagnostic::error("E207", "app/src/main.fret", Some((5, 9)), "duplicate key");

    // Exact identical ordered slices pass.
    assert_diagnostics_equal(
        &[d_a.clone(), d_b.clone()],
        &[d_a.clone(), d_b.clone()],
        "equal",
    );

    // Swapped order must fail.
    assert!(
        std::panic::catch_unwind(|| {
            assert_diagnostics_equal(
                &[d_a.clone(), d_b.clone()],
                &[d_b.clone(), d_a.clone()],
                "swapped order",
            );
        })
        .is_err(),
        "comparator must reject swapped diagnostic ordering"
    );

    // Different message at identical (path, span, code, severity) must fail.
    let d_a_msg = CompilerDiagnostic::error(
        "E205",
        "app/src/main.fret",
        Some((0, 4)),
        "different diagnostic message",
    );
    assert!(
        std::panic::catch_unwind(|| {
            assert_diagnostics_equal(std::slice::from_ref(&d_a), &[d_a_msg], "message diff");
        })
        .is_err(),
        "comparator must reject differing messages at the same span"
    );

    // Different related_spans must fail.
    let mut d_a_rel = d_a.clone();
    let mut rel = RelatedSpan::default();
    rel.path = "app/src/main.fret".into();
    rel.span = (10, 14);
    rel.message = "previous declaration here".into();
    d_a_rel.related_spans = rel.into();
    assert!(
        std::panic::catch_unwind(|| {
            assert_diagnostics_equal(&[d_a], &[d_a_rel], "related_spans diff");
        })
        .is_err(),
        "comparator must reject differing related_spans"
    );
}

#[test]
fn draw_list_geometry_audit_rejects_cross_layer_pops_and_bad_glyphs() {
    use fret_render::{
        BlendMode, ClipBox, ClipShape, Color, Corners, DrawCmd, DrawList, GlyphRunSource, Rect,
    };

    let identity = [
        [1.0, 0.0, 0.0, 0.0],
        [0.0, 1.0, 0.0, 0.0],
        [0.0, 0.0, 1.0, 0.0],
        [0.0, 0.0, 0.0, 1.0],
    ];

    // Valid layer-framed clip & transform pass cleanly.
    let mut valid = DrawList::new();
    let clip = ClipShape::Box(ClipBox::new(
        Rect::new(0.0, 0.0, 100.0, 100.0),
        Corners::default(),
    ));
    valid.push(DrawCmd::PushClip(clip));
    valid.push_transform(identity);
    valid.push(DrawCmd::PushLayer {
        opacity: 1.0,
        blend_mode: BlendMode::default(),
        bounds: Rect::new(0.0, 0.0, 100.0, 100.0),
        effect: None,
    });
    valid.push(DrawCmd::PushClip(clip));
    valid.push(DrawCmd::PopClip);
    valid.push(DrawCmd::PopLayer);
    valid.push(DrawCmd::PopTransform);
    valid.push(DrawCmd::PopClip);
    let (cmds, xforms) = audit_draw_list_geometry(&valid);
    assert_eq!((cmds, xforms), (8, 1));

    // Cross-layer PopClip (popping outer clip from inside PushLayer) must fail.
    let mut cross_clip = DrawList::new();
    cross_clip.push(DrawCmd::PushClip(clip));
    cross_clip.push(DrawCmd::PushLayer {
        opacity: 1.0,
        blend_mode: BlendMode::default(),
        bounds: Rect::new(0.0, 0.0, 50.0, 50.0),
        effect: None,
    });
    cross_clip.push(DrawCmd::PopClip);
    cross_clip.push(DrawCmd::PopLayer);
    assert!(
        std::panic::catch_unwind(|| audit_draw_list_geometry(&cross_clip)).is_err(),
        "audit must reject PopClip crossing PushLayer baseline"
    );

    // Cross-layer PopTransform must fail.
    let mut cross_xform = DrawList::new();
    cross_xform.push_transform(identity);
    cross_xform.push(DrawCmd::PushLayer {
        opacity: 1.0,
        blend_mode: BlendMode::default(),
        bounds: Rect::new(0.0, 0.0, 50.0, 50.0),
        effect: None,
    });
    cross_xform.push(DrawCmd::PopTransform);
    cross_xform.push(DrawCmd::PopLayer);
    assert!(
        std::panic::catch_unwind(|| audit_draw_list_geometry(&cross_xform)).is_err(),
        "audit must reject PopTransform crossing PushLayer baseline"
    );

    // PopLayer with unpopped inner PushClip must fail.
    let mut leaked_clip_in_layer = DrawList::new();
    leaked_clip_in_layer.push(DrawCmd::PushLayer {
        opacity: 1.0,
        blend_mode: BlendMode::default(),
        bounds: Rect::new(0.0, 0.0, 50.0, 50.0),
        effect: None,
    });
    leaked_clip_in_layer.push(DrawCmd::PushClip(clip));
    leaked_clip_in_layer.push(DrawCmd::PopLayer);
    leaked_clip_in_layer.push(DrawCmd::PopClip);
    assert!(
        std::panic::catch_unwind(|| audit_draw_list_geometry(&leaked_clip_in_layer)).is_err(),
        "audit must reject PopLayer before inner clips are restored"
    );

    // Out-of-bounds GlyphRun text slice must fail.
    let mut bad_glyph_slice = DrawList::new();
    bad_glyph_slice.push(DrawCmd::GlyphRun {
        source: GlyphRunSource::Text { start: 0, count: 1 },
        color: Color::WHITE,
        offset: [0.0, 0.0],
        stroke_width: 0.0,
        flags: Default::default(),
        gradient: None,
    });
    assert!(
        std::panic::catch_unwind(|| audit_draw_list_geometry(&bad_glyph_slice)).is_err(),
        "audit must reject out-of-bounds GlyphRun slice"
    );
}

#[test]
fn compile_invariants_corpus_and_structural_mutation_sweep() {
    use fret_compiler::{CompileOptions, MemoryPackageFs, Severity, compile_package};

    let over_limit = vec![b'a'; MAX_INPUT_BYTES + 1];
    assert!(compile_invariants(&over_limit).is_none());
    assert!(compile_invariants(&[]).is_none());

    let valid = compile_invariants(include_bytes!(
        "../corpus/compile_invariants/valid_full_module.fret"
    ))
    .expect("valid_full_module seed runs");
    assert_eq!(valid.modules_checked, 1, "{valid:?}");
    assert_eq!(valid.raw_modules_checked, 1, "{valid:?}");
    assert_eq!(valid.structured_modules_checked, 0, "{valid:?}");
    assert_eq!(valid.bundles_emitted, 1, "{valid:?}");
    assert_eq!(valid.error_rejections, 0, "{valid:?}");

    let or_pat = compile_invariants(include_bytes!(
        "../corpus/compile_invariants/or_patterns_match.fret"
    ))
    .expect("or_patterns_match seed runs");
    assert_eq!(or_pat.modules_checked, 1, "{or_pat:?}");
    assert_eq!(or_pat.raw_modules_checked, 1, "{or_pat:?}");
    assert_eq!(or_pat.bundles_emitted, 1, "{or_pat:?}");
    assert_eq!(or_pat.error_rejections, 0, "{or_pat:?}");

    let valid_mod = compile_invariants(include_bytes!(
        "../corpus/compile_invariants/mutate_valid_and_mod.bin"
    ))
    .expect("mutate_valid_and_mod seed runs");
    assert_eq!(valid_mod.structured_modules_checked, 1, "{valid_mod:?}");
    assert_eq!(valid_mod.bundles_emitted, 1, "{valid_mod:?}");
    assert_eq!(valid_mod.mods_checked, 1, "{valid_mod:?}");
    assert_eq!(valid_mod.mods_emitted, 1, "{valid_mod:?}");
    assert_eq!(valid_mod.mod_error_rejections, 0, "{valid_mod:?}");

    // Dedicated invalid Mod & truncated Mod seeds must emit clean App but reject Mod.
    for mod_seed in [
        include_bytes!("../corpus/compile_invariants/mutate_invalid_mod.bin").as_slice(),
        include_bytes!("../corpus/compile_invariants/mutate_truncated_mod.bin").as_slice(),
    ] {
        let report = compile_invariants(mod_seed).expect("invalid/truncated mod seed runs");
        assert_eq!(report.structured_modules_checked, 1, "{report:?}");
        assert_eq!(report.bundles_emitted, 1, "{report:?}");
        assert_eq!(report.mods_checked, 1, "{report:?}");
        assert_eq!(report.mods_emitted, 0, "{report:?}");
        assert_eq!(report.mod_error_rejections, 1, "{report:?}");
    }

    // All 64 zero-mutation feature_mask combinations must compile cleanly (App + Mod).
    for mask in 0u8..64u8 {
        let seed = [0x01, mask, 0x00];
        let report = compile_invariants(&seed).expect("zero-mutation mask runs");
        assert_eq!(
            report.bundles_emitted, 1,
            "feature_mask={mask:#04x} failed baseline App compile: {report:?}"
        );
        assert_eq!(
            report.mods_emitted, 1,
            "feature_mask={mask:#04x} failed baseline Mod compile: {report:?}"
        );
    }

    // Deterministic negative seeds: verify zero bundles emitted and expected diagnostic codes.
    let compile_raw = |bytes: &[u8]| {
        let mut fs = MemoryPackageFs::new();
        fs.insert_text(
            "app/fret.toml",
            "[package]\nname = 'fuzz_app'\nversion = '1.0.0'\nrole = 'app'\nentry = 'src/main.fret'\n[exports]\n'.' = 'src/main.fret'\n",
        );
        fs.insert_text("app/src/main.fret", std::str::from_utf8(bytes).unwrap());
        compile_package(&fs, "app", None, &CompileOptions::default())
    };

    for (name, seed, expected_code) in [
        (
            "malformed_truncated.fret",
            include_bytes!("../corpus/compile_invariants/malformed_truncated.fret").as_slice(),
            Some("E101"),
        ),
        (
            "cycles.fret",
            include_bytes!("../corpus/compile_invariants/cycles.fret").as_slice(),
            Some("E216"),
        ),
        (
            "named_calls_and_types.fret",
            include_bytes!("../corpus/compile_invariants/named_calls_and_types.fret").as_slice(),
            Some("E205"),
        ),
        (
            "utf8_cjk_emoji_errors.fret",
            include_bytes!("../corpus/compile_invariants/utf8_cjk_emoji_errors.fret").as_slice(),
            Some("E205"),
        ),
        (
            "duplicate_decls_and_fields.fret",
            include_bytes!("../corpus/compile_invariants/duplicate_decls_and_fields.fret")
                .as_slice(),
            None,
        ),
    ] {
        let report = compile_invariants(seed).expect("negative seed runs");
        assert_eq!(report.raw_modules_checked, 1, "{name}: {report:?}");
        assert_eq!(report.bundles_emitted, 0, "{name}: {report:?}");
        assert_eq!(report.error_rejections, 1, "{name}: {report:?}");
        if let Some(code) = expected_code {
            let out = compile_raw(seed);
            assert!(out.fretb.is_none(), "{name} must not emit .fretb");
            assert!(
                out.diagnostics
                    .iter()
                    .any(|d| d.severity == Severity::Error && d.code == code),
                "{name} expected error code {code}, got: {:#?}",
                out.diagnostics
            );
        }
    }

    let dup_mut = compile_invariants(include_bytes!(
        "../corpus/compile_invariants/mutate_duplicates_and_cycles.bin"
    ))
    .expect("mutate_duplicates_and_cycles seed runs");
    assert_eq!(dup_mut.structured_modules_checked, 1, "{dup_mut:?}");
    assert_eq!(dup_mut.bundles_emitted, 0, "{dup_mut:?}");
    assert!(dup_mut.error_rejections >= 1, "{dup_mut:?}");

    let mut state = 0xc0a1_1e00_5eed_1234u64;
    let mut total_emitted = 0usize;
    let mut total_rejected = 0usize;
    for round in 0..48 {
        let mut buf = Vec::with_capacity(24);
        for _ in 0..24 {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            buf.push((state >> 56) as u8);
        }
        if round == 0 {
            buf[0] = 0x01;
            buf[1] = 0x3f;
            buf[2] = 0x00;
        }
        let report = compile_invariants(&buf).expect("prng compile_invariants stream runs");
        assert_eq!(report.structured_modules_checked, 1, "{report:?}");
        total_emitted += report.bundles_emitted;
        total_rejected += report.error_rejections;
    }
    assert!(total_emitted >= 1, "sweep must emit verified bundles");
    assert!(total_rejected >= 1, "sweep must exercise error rejections");
}

#[test]
fn stateful_ui_universal_invariants_corpus_and_sweep() {
    let over_limit = vec![0x55u8; MAX_INPUT_BYTES + 1];
    assert!(stateful_ui_invariants(&over_limit).is_none());
    assert!(stateful_ui_invariants(&[]).is_none());

    let quiescence_seed = include_bytes!("../corpus/stateful_ui/quiescence-after-motion-timers");
    let _ = stateful_ui(quiescence_seed);
    let q = stateful_ui_invariants(quiescence_seed).expect("quiescence seed runs");
    assert!(q.quiescence_checks >= 3, "{q:?}");
    assert!(q.idle_frames_verified >= 18, "{q:?}");
    assert!(q.tooltip_cycles >= 1, "{q:?}");
    assert!(q.hold_cancels >= 1, "{q:?}");
    assert!(q.hold_completions >= 1, "{q:?}");
    assert!(q.geometry_audits >= 1, "{q:?}");

    let rapid_seed = include_bytes!("../corpus/stateful_ui/rapid-toggle-burst");
    let _ = stateful_ui(rapid_seed);
    let r = stateful_ui_invariants(rapid_seed).expect("rapid-toggle seed runs");
    assert_eq!(r.rapid_toggle_bursts, 3, "{r:?}");
    assert!(r.reinteractions_verified >= 3, "{r:?}");
    assert!(r.quiescence_checks >= 2, "{r:?}");

    let interrupt_seed = include_bytes!("../corpus/stateful_ui/mid-gesture-interrupt-sweep");
    let _ = stateful_ui(interrupt_seed);
    let m = stateful_ui_invariants(interrupt_seed).expect("mid-gesture interrupt seed runs");
    assert_eq!(m.mid_gesture_interrupts, 6, "{m:?}");
    assert!(m.reinteractions_verified >= 6, "{m:?}");
    assert!(m.quiescence_checks >= 2, "{m:?}");
    // Collapse device bit to verify all 6 (control x interrupt) pairs are covered by the fixed seed.
    let collapsed_controls_x_interrupts =
        (m.interrupt_matrix_mask | (m.interrupt_matrix_mask >> 6)) & 0b11_1111;
    assert_eq!(
        collapsed_controls_x_interrupts, 0b11_1111,
        "mid-gesture-interrupt-sweep must cover all 6 (control x interrupt) combinations: {m:?}"
    );
    // Also verify both Mouse (bits 0..6) and Touch (bits 6..12) were exercised.
    assert_ne!(m.interrupt_matrix_mask & 0b11_1111, 0, "{m:?}");
    assert_ne!((m.interrupt_matrix_mask >> 6) & 0b11_1111, 0, "{m:?}");

    let geom_seed = include_bytes!("../corpus/stateful_ui/geometry-transform-chaos");
    let _ = stateful_ui(geom_seed);
    let g = stateful_ui_invariants(geom_seed).expect("geometry-transform chaos seed runs");
    assert!(g.scroll_changes >= 3, "{g:?}");
    assert!(g.geometry_audits >= 10, "{g:?}");
    assert!(g.draw_cmds_audited > 0, "{g:?}");
    assert!(g.transforms_audited > 0, "{g:?}");
    assert!(g.quiescence_checks >= 2, "{g:?}");

    let mut state = 0x57a7_ef01_beef_9876u64;
    let mut prng_interrupt_matrix = 0u16;
    for _ in 0..32 {
        let mut buf = Vec::with_capacity(32);
        for _ in 0..32 {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            buf.push((state >> 56) as u8);
        }
        let report = stateful_ui_invariants(&buf).expect("prng stateful_ui_invariants runs");
        assert!(report.quiescence_checks >= 1, "{report:?}");
        assert!(report.idle_frames_verified >= 6, "{report:?}");
        assert!(report.geometry_audits >= 2, "{report:?}");
        prng_interrupt_matrix |= report.interrupt_matrix_mask;
    }
    assert_eq!(
        prng_interrupt_matrix,
        (1u16 << 12) - 1,
        "PRNG sweep must cover all 12 (device x control x interrupt) combinations: mask={prng_interrupt_matrix:#06x}"
    );
}

#[test]
fn ttc_extract_corpus_and_adversarial_sweep() {
    use fret_compiler::{CompileOptions, MemoryPackageFs};
    use fret_data::runtime::FretBundle;
    use fret_render::TtcError;
    use skrifa::{
        FontRef, MetadataProvider,
        instance::{LocationRef, Size},
    };

    let make_sfnt_with_tables = |units: u16, ascender: i16, table_count: usize| -> Vec<u8> {
        assert!((1..=256).contains(&table_count));
        let dir_end = 12 + table_count * 16;
        let head_off = dir_end;
        let hhea_off = head_off + 56;
        let mut out = vec![0u8; dir_end];
        let n = table_count as u16;
        let entry_selector = n.ilog2() as u16;
        let search_range = (1u16 << entry_selector) * 16;
        let range_shift = n * 16 - search_range;
        out[..4].copy_from_slice(b"\0\x01\0\0");
        out[4..6].copy_from_slice(&n.to_be_bytes());
        out[6..8].copy_from_slice(&search_range.to_be_bytes());
        out[8..10].copy_from_slice(&entry_selector.to_be_bytes());
        out[10..12].copy_from_slice(&range_shift.to_be_bytes());

        // Table 0: mandatory 54-byte `head` (padded to 56).
        out[12..16].copy_from_slice(b"head");
        out[20..24].copy_from_slice(&(head_off as u32).to_be_bytes());
        out[24..28].copy_from_slice(&54u32.to_be_bytes());
        let mut head = [0u8; 56];
        head[..8].copy_from_slice(b"\0\x01\0\0\0\x01\0\0");
        head[12..16].copy_from_slice(&0x5F0F_3CF5u32.to_be_bytes());
        head[18..20].copy_from_slice(&units.to_be_bytes());
        out.extend_from_slice(&head);

        if table_count >= 2 {
            out[28..32].copy_from_slice(b"hhea");
            out[36..40].copy_from_slice(&(hhea_off as u32).to_be_bytes());
            out[40..44].copy_from_slice(&36u32.to_be_bytes());
            let mut hhea = [0u8; 36];
            hhea[..4].copy_from_slice(&0x0001_0000u32.to_be_bytes());
            hhea[4..6].copy_from_slice(&ascender.to_be_bytes());
            hhea[6..8].copy_from_slice(&(-200i16).to_be_bytes());
            hhea[8..10].copy_from_slice(&100i16.to_be_bytes());
            hhea[34..36].copy_from_slice(&1u16.to_be_bytes());
            out.extend_from_slice(&hhea);
        }

        // Extra distinct-tag tables with odd lengths (1..=3 bytes) to exercise zero-padding checks.
        for i in 2..table_count {
            let rec_off = 12 + i * 16;
            let tag = [b'z', b't', b'A' + ((i / 26) as u8), b'A' + ((i % 26) as u8)];
            let tbl_off = out.len() as u32;
            let len = (i % 3) + 1;
            out[rec_off..rec_off + 4].copy_from_slice(&tag);
            out[rec_off + 8..rec_off + 12].copy_from_slice(&tbl_off.to_be_bytes());
            out[rec_off + 12..rec_off + 16].copy_from_slice(&(len as u32).to_be_bytes());
            for b in 0..len {
                out.push((i.wrapping_add(b) & 0xff) as u8);
            }
            let pad = (4 - (len & 3)) & 3;
            out.resize(out.len() + pad, 0);
        }
        out
    };

    let make_ttc = |faces: &[&[u8]], version: u32| -> Vec<u8> {
        let header_len = 12 + faces.len() * 4 + if version == 0x0002_0000 { 12 } else { 0 };
        let mut dir_cursor = header_len;
        let mut dir_offsets = Vec::with_capacity(faces.len());
        for face in faces {
            let n = u16::from_be_bytes([face[4], face[5]]) as usize;
            dir_offsets.push(dir_cursor as u32);
            dir_cursor += 12 + n * 16;
        }
        let payload_base = (dir_cursor + 3) & !3;
        let mut dirs = Vec::new();
        let mut payloads = Vec::new();
        for face in faces {
            let n = u16::from_be_bytes([face[4], face[5]]) as usize;
            dirs.extend_from_slice(&face[..12]);
            for i in 0..n {
                let rec = &face[12 + i * 16..12 + (i + 1) * 16];
                let off = u32::from_be_bytes(rec[8..12].try_into().unwrap()) as usize;
                let len = u32::from_be_bytes(rec[12..16].try_into().unwrap()) as usize;
                let abs_off = (payload_base + payloads.len()) as u32;
                dirs.extend_from_slice(&rec[0..8]);
                dirs.extend_from_slice(&abs_off.to_be_bytes());
                dirs.extend_from_slice(&(len as u32).to_be_bytes());
                payloads.extend_from_slice(&face[off..off + len]);
                let pad = (4 - (len & 3)) & 3;
                payloads.resize(payloads.len() + pad, 0);
            }
        }
        let mut out = Vec::new();
        out.extend_from_slice(b"ttcf");
        out.extend_from_slice(&version.to_be_bytes());
        out.extend_from_slice(&(faces.len() as u32).to_be_bytes());
        for off in dir_offsets {
            out.extend_from_slice(&off.to_be_bytes());
        }
        if version == 0x0002_0000 {
            out.extend_from_slice(&[0u8; 12]);
        }
        out.extend_from_slice(&dirs);
        out.resize(payload_base, 0);
        out.extend_from_slice(&payloads);
        out
    };

    // Short selector (< 2 bytes) returns None.
    assert!(ttc_extract(&[]).is_none());
    assert!(ttc_extract(&[0]).is_none());

    // 1. Valid standalone .ttf (face 0 succeeds zero-copy, face 1 rejected).
    let sfnt0 = make_sfnt_with_tables(1_000, 800, 2);
    let sfnt1 = make_sfnt_with_tables(2_048, 1_800, 2);
    assert_eq!(ttc_extract_direct(&sfnt0, 0), Ok(sfnt0.len()));
    assert_eq!(
        ttc_extract_direct(&sfnt0, 1),
        Err(TtcError::FaceIndexOutOfRange)
    );
    // Malformed standalone SFNT rejected before borrowing.
    assert_eq!(
        ttc_extract_direct(&[0, 1, 0, 0, 0, 1, 0, 16, 0, 0, 0, 0], 0),
        Err(TtcError::OutOfBounds)
    );
    let mut typ1 = sfnt0.clone();
    typ1[..4].copy_from_slice(b"typ1");
    assert_eq!(ttc_extract_direct(&typ1, 0), Err(TtcError::InvalidMagic));

    // 2. Valid 2-face .ttc (v1.0 and v2.0) + 2-byte selector harness checks.
    for version in [0x0001_0000u32, 0x0002_0000u32] {
        let ttc = make_ttc(&[&sfnt0, &sfnt1], version);
        assert!(ttc_extract_direct(&ttc, 0).is_ok());
        assert!(ttc_extract_direct(&ttc, 1).is_ok());
        assert_eq!(
            ttc_extract_direct(&ttc, 2),
            Err(TtcError::FaceIndexOutOfRange)
        );
        assert_eq!(
            ttc_extract_direct(&ttc, u32::MAX),
            Err(TtcError::FaceIndexOutOfRange)
        );

        let mut wrapped0 = 0u16.to_le_bytes().to_vec();
        wrapped0.extend_from_slice(&ttc);
        assert!(matches!(ttc_extract(&wrapped0), Some(Ok(_))));
        let mut wrapped1 = 1u16.to_le_bytes().to_vec();
        wrapped1.extend_from_slice(&ttc);
        assert!(matches!(ttc_extract(&wrapped1), Some(Ok(_))));
        let mut wrapped_oob = 0xffffu16.to_le_bytes().to_vec();
        wrapped_oob.extend_from_slice(&ttc);
        assert_eq!(
            ttc_extract(&wrapped_oob),
            Some(Err(TtcError::FaceIndexOutOfRange))
        );
    }

    // 3. Table-count boundaries: 1, 3, 255, and 256 tables (searchRange/entrySelector/rangeShift + padding).
    for table_count in [1usize, 3, 255, 256] {
        let face = make_sfnt_with_tables(1_000, 800, table_count);
        let ttc = make_ttc(&[&face], 0x0001_0000);
        assert!(
            ttc_extract_direct(&ttc, 0).is_ok(),
            "table_count={table_count} must extract cleanly"
        );
    }

    // 4. 1024-face TTC boundary: face_index 1023 succeeds via 2-byte selector, 1024 fails OOB.
    {
        let num_fonts = 1024usize;
        let dir_offset = (12 + num_fonts * 4) as u32;
        let payload_off = dir_offset + 12 + 16;
        let mut ttc1024 = Vec::with_capacity(payload_off as usize + 56);
        ttc1024.extend_from_slice(b"ttcf");
        ttc1024.extend_from_slice(&0x0001_0000u32.to_be_bytes());
        ttc1024.extend_from_slice(&(num_fonts as u32).to_be_bytes());
        for _ in 0..num_fonts {
            ttc1024.extend_from_slice(&dir_offset.to_be_bytes());
        }
        ttc1024.extend_from_slice(b"\0\x01\0\0\0\x01\0\x10\0\0\0\0");
        ttc1024.extend_from_slice(b"head\0\0\0\0");
        ttc1024.extend_from_slice(&payload_off.to_be_bytes());
        ttc1024.extend_from_slice(&54u32.to_be_bytes());
        let mut head = [0u8; 56];
        head[18..20].copy_from_slice(&1000u16.to_be_bytes());
        ttc1024.extend_from_slice(&head);

        let mut wrapped_1023 = 1023u16.to_le_bytes().to_vec();
        wrapped_1023.extend_from_slice(&ttc1024);
        assert!(matches!(ttc_extract(&wrapped_1023), Some(Ok(_))));

        let mut wrapped_1024 = 1024u16.to_le_bytes().to_vec();
        wrapped_1024.extend_from_slice(&ttc1024);
        assert_eq!(
            ttc_extract(&wrapped_1024),
            Some(Err(TtcError::FaceIndexOutOfRange))
        );
    }

    // 5. Real shared-payload multi-face TTC: two faces sharing identical table payload offsets.
    {
        let header_len = 12 + 2 * 4; // 20
        let face0_dir = header_len; // 20 (12 + 2*16 = 44 bytes)
        let face1_dir = face0_dir + 44; // 64 (12 + 2*16 = 44 bytes)
        let shared_head_off = (face1_dir + 44) as u32; // 108
        let shared_hhea_off = shared_head_off + 56; // 164
        let mut shared_ttc = Vec::new();
        shared_ttc.extend_from_slice(b"ttcf\0\x01\0\0\0\0\0\x02");
        shared_ttc.extend_from_slice(&(face0_dir as u32).to_be_bytes());
        shared_ttc.extend_from_slice(&(face1_dir as u32).to_be_bytes());
        for _ in 0..2 {
            shared_ttc.extend_from_slice(b"\0\x01\0\0\0\x02\0\x20\0\x01\0\0");
            shared_ttc.extend_from_slice(b"head\0\0\0\0");
            shared_ttc.extend_from_slice(&shared_head_off.to_be_bytes());
            shared_ttc.extend_from_slice(&54u32.to_be_bytes());
            shared_ttc.extend_from_slice(b"hhea\0\0\0\0");
            shared_ttc.extend_from_slice(&shared_hhea_off.to_be_bytes());
            shared_ttc.extend_from_slice(&36u32.to_be_bytes());
        }
        shared_ttc.extend_from_slice(&sfnt0[44..100]);
        shared_ttc.extend_from_slice(&sfnt0[100..136]);
        assert!(ttc_extract_direct(&shared_ttc, 0).is_ok());
        assert!(ttc_extract_direct(&shared_ttc, 1).is_ok());
    }

    // 6. Valid & invalid v2.0 DSIG descriptors and overlapping face directory.
    let valid_ttc = make_ttc(&[&sfnt0, &sfnt1], 0x0002_0000);
    {
        let mut valid_dsig = valid_ttc.clone();
        let dsig_off = valid_dsig.len() as u32;
        valid_dsig.extend_from_slice(&[0u8; 24]);
        valid_dsig[20..24].copy_from_slice(b"DSIG");
        valid_dsig[24..28].copy_from_slice(&24u32.to_be_bytes());
        valid_dsig[28..32].copy_from_slice(&dsig_off.to_be_bytes());
        assert!(ttc_extract_direct(&valid_dsig, 0).is_ok());
        assert!(ttc_extract_direct(&valid_dsig, 1).is_ok());

        let mut bad_dsig_len = valid_ttc.clone();
        bad_dsig_len[24..28].copy_from_slice(&8u32.to_be_bytes());
        assert_eq!(
            ttc_extract_direct(&bad_dsig_len, 0),
            Err(TtcError::InvalidDsig)
        );

        let mut bad_dsig_tag = valid_ttc.clone();
        bad_dsig_tag[20..24].copy_from_slice(b"XXXX");
        assert_eq!(
            ttc_extract_direct(&bad_dsig_tag, 0),
            Err(TtcError::InvalidDsig)
        );

        let mut oob_dsig = valid_dsig.clone();
        oob_dsig[24..28].copy_from_slice(&100u32.to_be_bytes());
        assert_eq!(ttc_extract_direct(&oob_dsig, 0), Err(TtcError::InvalidDsig));

        let mut overlap_dir = valid_ttc.clone();
        overlap_dir[12..16].copy_from_slice(&20u32.to_be_bytes());
        assert_eq!(
            ttc_extract_direct(&overlap_dir, 0),
            Err(TtcError::OutOfBounds)
        );
    }

    // 7. Truncated `ttcf` headers across every cut length.
    for cut in 0..32 {
        assert!(
            ttc_extract_direct(&valid_ttc[..cut], 0).is_err(),
            "cut {cut} must fail"
        );
    }

    // 8. Duplicate table tags (with valid `head`) -> DuplicateTableTag.
    let mut dup = Vec::new();
    dup.extend_from_slice(b"ttcf\0\x01\0\0\0\0\0\x01\0\0\0\x10");
    dup.extend_from_slice(b"\0\x01\0\0\0\x03\0\x20\0\x01\0\x10");
    let head_off = (16 + 12 + 3 * 16) as u32;
    let data_off = head_off + 56;
    dup.extend_from_slice(b"head\0\0\0\0");
    dup.extend_from_slice(&head_off.to_be_bytes());
    dup.extend_from_slice(&54u32.to_be_bytes());
    for _ in 0..2 {
        dup.extend_from_slice(b"name\0\0\0\0");
        dup.extend_from_slice(&data_off.to_be_bytes());
        dup.extend_from_slice(&4u32.to_be_bytes());
    }
    dup.resize(data_off as usize, 0);
    dup.extend_from_slice(&[1, 2, 3, 4]);
    assert_eq!(
        ttc_extract_direct(&dup, 0),
        Err(TtcError::DuplicateTableTag)
    );

    // 9. Amplification bomb: 200 distinct tables (including `head`) aliasing a 1000-byte slice (> 64 KiB cap).
    let mut bomb = Vec::new();
    let num_tables = 200u16;
    bomb.extend_from_slice(b"ttcf\0\x01\0\0\0\0\0\x01\0\0\0\x10");
    bomb.extend_from_slice(b"\0\x01\0\0");
    bomb.extend_from_slice(&num_tables.to_be_bytes());
    bomb.extend_from_slice(&[0u8; 6]);
    let shared_off = (16 + 12 + usize::from(num_tables) * 16) as u32;
    for i in 0..num_tables {
        let tag = if i == 0 {
            *b"head"
        } else {
            [b'X', b'Y', b'A' + (i / 26) as u8, b'A' + (i % 26) as u8]
        };
        bomb.extend_from_slice(&tag);
        bomb.extend_from_slice(&0u32.to_be_bytes());
        bomb.extend_from_slice(&shared_off.to_be_bytes());
        bomb.extend_from_slice(&1000u32.to_be_bytes());
    }
    bomb.resize(shared_off as usize + 1000, 0x55);
    assert_eq!(
        ttc_extract_direct(&bomb, 0),
        Err(TtcError::SizeLimitExceeded)
    );

    // 10. Zero tables -> InvalidTableCount; short or missing `head` -> InvalidHeadTable.
    let mut zero_tables = Vec::new();
    zero_tables.extend_from_slice(b"ttcf\0\x01\0\0\0\0\0\x01\0\0\0\x10");
    zero_tables.extend_from_slice(b"\0\x01\0\0\0\0\0\0\0\0\0\0");
    assert_eq!(
        ttc_extract_direct(&zero_tables, 0),
        Err(TtcError::InvalidTableCount)
    );

    let mut short_head = Vec::new();
    short_head.extend_from_slice(b"ttcf\0\x01\0\0\0\0\0\x01\0\0\0\x10");
    short_head.extend_from_slice(b"\0\x01\0\0\0\x01\0\x10\0\0\0\0");
    short_head.extend_from_slice(b"head\0\0\0\0");
    short_head.extend_from_slice(&44u32.to_be_bytes());
    short_head.extend_from_slice(&53u32.to_be_bytes());
    short_head.resize(44 + 53, 0);
    assert_eq!(
        ttc_extract_direct(&short_head, 0),
        Err(TtcError::InvalidHeadTable)
    );

    // 11. P1-3 differential test: `fret-compiler` baked font metrics match `skrifa 0.50.0`
    // (`Metrics::new`) across CUBIC_GLYF (`OS/2 USE_TYPO_METRICS` bit 7 set), TINOS_SUBSET,
    // AHEM, VAZIRMATN_VAR (missing `OS/2`), and a multi-face TTC packing real fonts!
    let expected_skrifa_metrics = |bytes: &[u8], face_index: u32| -> [f32; 4] {
        let font = FontRef::from_index(bytes, face_index).expect("skrifa parses test font");
        let m = font.metrics(Size::unscaled(), LocationRef::default());
        let units = f32::from(m.units_per_em);
        [
            m.ascent / units,
            -m.descent / units,
            m.leading / units,
            units,
        ]
    };

    let real_ttc = make_ttc(
        &[
            font_test_data::CUBIC_GLYF,
            font_test_data::TINOS_SUBSET,
            font_test_data::AHEM,
            font_test_data::VAZIRMATN_VAR,
        ],
        0x0002_0000,
    );
    for idx in 0..4u32 {
        assert!(ttc_extract_direct(&real_ttc, idx).is_ok());
    }

    let mut fs = MemoryPackageFs::new();
    fs.insert_text(
        "fret.toml",
        r#"
[package]
name = "metrics_diff"
version = "1.0.0"
role = "app"
entry = "src/main.fret"

[fonts.families]
"Cubic" = { files = [{ path = "fonts/suite.ttc", face_index = 0 }], fallback = ["Tinos"] }
"Tinos" = { files = [{ path = "fonts/suite.ttc", face_index = 1 }], fallback = ["Ahem"] }
"Ahem" = { files = [{ path = "fonts/suite.ttc", face_index = 2 }], fallback = ["Vazir"] }
"Vazir" = { files = [{ path = "fonts/suite.ttc", face_index = 3 }], fallback = ["Cubic"] }
"#,
    );
    fs.insert_text(
        "src/main.fret",
        "@fret(1)\nexport component Main() { col { text(\"0\", font_family: \"Cubic\"); text(\"1\", font_family: \"Tinos\"); text(\"2\", font_family: \"Ahem\"); text(\"3\", font_family: \"Vazir\") } }\n",
    );
    fs.insert_bytes("fonts/suite.ttc", real_ttc.clone());
    let bundle = FretBundle::compile_package(&fs, "", None, &CompileOptions::default()).unwrap();
    // Families are ordered alphabetically by BTreeMap key: Ahem(2), Cubic(0), Tinos(1), Vazir(3).
    for (bundle_id, name, face_idx) in [
        (0u32, "Ahem", 2u32),
        (1, "Cubic", 0),
        (2, "Tinos", 1),
        (3, "Vazir", 3),
    ] {
        assert_eq!(bundle.font_family(bundle_id), Some(name));
        assert_eq!(
            bundle.font_metrics(bundle_id),
            Some(expected_skrifa_metrics(&real_ttc, face_idx)),
            "baked metrics for {name} (face {face_idx}) must match skrifa 0.50.0 exactly"
        );
    }

    // 12. Systematic byte-flip and PRNG mutation sweep on a valid 2-face TTC (must never panic).
    let mut state = 0x77c0_face_1234_5678u64;
    for byte_idx in 0..valid_ttc.len() {
        let mut flipped = valid_ttc.clone();
        flipped[byte_idx] ^= 0x5a;
        let _ = ttc_extract_direct(&flipped, (byte_idx as u32) % 3);
    }
    for _ in 0..128 {
        let len = ((state >> 48) as usize % 256) + 2;
        let mut buf = Vec::with_capacity(len);
        for _ in 0..len {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            buf.push((state >> 56) as u8);
        }
        let _ = ttc_extract(&buf);
    }
}

#[test]
fn rich_doc_100k_vec_tree_oracle() {
    use fret_fuzz::rich_doc::{OPERATIONS, campaign};
    let report = campaign(100_000);
    println!("{report:?}");
    assert!(report.effective_ops >= 100_000);
    assert_eq!(report.counts.iter().sum::<usize>(), report.effective_ops);
    for (name, n) in OPERATIONS.into_iter().zip(report.counts) {
        assert!(n >= 500, "{name}: {n}")
    }
    assert!(report.rejected > 0 && report.no_ops > 0);
    assert!(report.reversed_restores >= 100);
    assert!(report.skip_selections >= 500);
    assert!(report.skip_restores >= 100);
    assert!(report.shifted_restores >= 10);
}

#[test]
fn rich_doc_join_boundaries() {
    fret_fuzz::rich_doc::join_seeds()
}
#[test]
fn rich_doc_depth_table_clipboard_and_mirror_skip() {
    fret_fuzz::rich_doc::regression_seeds()
}

#[test]
fn rich_doc_stream_chunk_invariance() {
    fret_fuzz::rich_doc::stream_chunk_invariance()
}
#[test]
fn rich_doc_formats_and_extraction() {
    fret_fuzz::rich_doc::formats_and_extraction()
}

#[test]
fn rich_doc_tight_chunk_limits_and_format_differential() {
    use fret_rich_doc::*;
    for (input, budget) in [
        ("a\n\n[x]: /url\n", 1),
        ("a\n===\n", 1),
        ("- a\n- b", 2),
        ("x|y\n---|---\na|b\n", 7),
    ] {
        fret_fuzz::rich_doc::format_differential(input.as_bytes());
        let mut limits = DecodeLimits::default();
        limits.max_blocks = budget;
        let mut region = StreamRegion::new(limits);
        for byte in input.as_bytes().chunks(1) {
            region.push_bytes(byte).unwrap();
        }
        assert_eq!(
            region.finish().unwrap(),
            import_markdown(input, limits).unwrap()
        );
    }
    for bytes in [
        b"<p><b>one</b> <i>two</i></p>".as_slice(),
        b"```rs\n\xff\n```\t\n",
        b"\xf0\xa0\x80",
    ] {
        fret_fuzz::rich_doc::format_differential(bytes);
    }
}
#[test]
fn rich_doc_open_paste_and_mixed_divider_skip() {
    use fret_rich_doc::*;
    let blocks = vec![
        Block::new(BlockKind::Paragraph, "ab"),
        Block::new(BlockKind::Paragraph, "cd"),
    ];
    let mut d = RichDocument::new(
        DocumentId(1.try_into().unwrap()),
        Default::default(),
        blocks.clone(),
    )
    .unwrap();
    let [a, b] = [0, 1].map(|i| d.state().editable_at(i).unwrap().id());
    let sel = DocSelection::Text(DocPoint::new(b, 1), DocPoint::new(a, 1));
    let bytes = d.state().extract_selection(&sel).unwrap().encode().unwrap();
    d.replace_selection(sel, DocSlice::decode(&bytes, Default::default()).unwrap())
        .unwrap();
    assert_eq!(d.state().export_blocks(), blocks);
    d.transact(
        [
            Step::text(a, 0..2, ""),
            Step::ConvertBlock(a, BlockKind::Divider),
            Step::text(b, 0..1, "C"),
        ],
        HistoryPolicy::Record,
    )
    .unwrap();
    d.transact([Step::text(b, 2..2, "!")], HistoryPolicy::Skip)
        .unwrap();
    assert_eq!(d.history().barriers(), 0);
    assert!(d.undo().unwrap());
    assert_eq!(d.state().block_by_id(b).unwrap().text(), "cd!");
    assert!(d.redo().unwrap());
    assert_eq!(
        d.state().block_by_id(a).unwrap().kind(),
        &BlockKind::Divider
    );
    assert_eq!(d.state().block_by_id(b).unwrap().text(), "Cd!");
}

#[test]
fn decode_dsbin_corpus_and_mutations() {
    use fret_dopesheet::{
        DopesheetSession,
        dopesheet::{
            DocId, FadeCurve, FadeEnvelope, FrameRate, KeyframeType, PayloadId, Tick, TickRange,
            binary::{DSBIN_HEADER_LEN, DSBIN_MAGIC, DSBIN_VERSION, DecodeLimits},
            curve::{Interpolation, KeyTangent, QuatInterp, TangentFlags, TangentMode},
            model::{
                Clip, ClipFades, ClipTrack, CurveKey, CurveTrack, DiscreteKind, DiscreteTrack,
                Marker, MarkerTrack, PayloadMeta, PayloadMetaKey, QuatTrack, TimelineDoc,
                TrackFlags, TrackKind, TrackProperties,
            },
            view::Viewport2D,
        },
        tighten_decode_limits,
    };

    fn dsbin_crc32(bytes: &[u8]) -> u32 {
        let mut crc = 0xFFFF_FFFF_u32;
        for &byte in bytes {
            crc ^= u32::from(byte);
            for _ in 0..8 {
                if (crc & 1) != 0 {
                    crc = (crc >> 1) ^ 0xEDB8_8320;
                } else {
                    crc >>= 1;
                }
            }
        }
        !crc
    }

    fn repair_dsbin_envelope(buf: &mut [u8]) {
        if buf.len() >= DSBIN_HEADER_LEN {
            let payload_len = (buf.len() - DSBIN_HEADER_LEN) as u32;
            buf[8..12].copy_from_slice(&payload_len.to_le_bytes());
            let crc = dsbin_crc32(&buf[DSBIN_HEADER_LEN..]);
            buf[12..16].copy_from_slice(&crc.to_le_bytes());
        }
    }

    // Build a rich .dsbin v2 document exercising curves (all KeyframeTypes & TangentFlags),
    // DiscreteTrack with PayloadMetaTable, QuatTrack, Clip with FadeEnvelopes, and
    // RULER_PINNED MarkerTrack.
    let mut doc = TimelineDoc::new(DocId(9001));

    let mut curve = CurveTrack::default();
    let mut t_weighted = KeyTangent {
        interpolation: Interpolation::CubicBezier,
        tangent_mode: TangentMode::Free,
        ..Default::default()
    };
    t_weighted.flags = TangentFlags::WEIGHTED;
    let mut t_mirrored = KeyTangent {
        interpolation: Interpolation::CubicBezier,
        tangent_mode: TangentMode::Aligned,
        ..Default::default()
    };
    t_mirrored.flags = TangentFlags::WEIGHTED | TangentFlags::MIRRORED_WEIGHT;

    let k0 = curve
        .insert_key(CurveKey::new(
            Tick(12_000),
            0.25,
            KeyTangent {
                interpolation: Interpolation::Constant,
                ..Default::default()
            },
        ))
        .unwrap();
    let k1 = curve
        .insert_key(CurveKey::new(Tick(24_000), 1.5, t_weighted))
        .unwrap();
    let k2 = curve
        .insert_key(CurveKey::new(Tick(36_000), -0.5, t_mirrored))
        .unwrap();
    let k3 = curve
        .insert_key(CurveKey::new(
            Tick(48_000),
            0.75,
            KeyTangent {
                interpolation: Interpolation::Linear,
                ..Default::default()
            },
        ))
        .unwrap();
    let k4 = curve
        .insert_key(CurveKey::new(Tick(60_000), 0.75, KeyTangent::default()))
        .unwrap();
    curve.set_key_type(k0, KeyframeType::Keyframe).unwrap();
    curve.set_key_type(k1, KeyframeType::Breakdown).unwrap();
    curve.set_key_type(k2, KeyframeType::Extreme).unwrap();
    curve.set_key_type(k3, KeyframeType::Jitter).unwrap();
    curve.set_key_type(k4, KeyframeType::MovingHold).unwrap();
    let curve_track = doc.add_track(None, TrackKind::Curve(curve)).unwrap();
    doc.set_track_properties(
        curve_track,
        TrackProperties {
            name: "Motion X".into(),
            ..Default::default()
        },
    )
    .unwrap();

    let mut disc = DiscreteTrack::default();
    disc.set_kind(DiscreteKind::Enum);
    disc.insert_key(Tick(6_000), PayloadId(10)).unwrap();
    disc.insert_key(Tick(30_000), PayloadId(20)).unwrap();
    let disc_track = doc.add_track(None, TrackKind::Discrete(disc)).unwrap();
    doc.upsert_payload_meta(
        PayloadMetaKey::Track(disc_track, PayloadId(10)),
        PayloadMeta {
            label: "Idle".into(),
            color_token: 1,
        },
    )
    .unwrap();
    doc.upsert_payload_meta(
        PayloadMetaKey::Track(disc_track, PayloadId(20)),
        PayloadMeta {
            label: "Jump".into(),
            color_token: 3,
        },
    )
    .unwrap();

    let mut quat = QuatTrack::default();
    quat.insert_key(Tick(12_000), [0.0, 0.0, 0.0, 1.0], QuatInterp::Slerp)
        .unwrap();
    quat.insert_key(
        Tick(48_000),
        [
            0.0,
            0.0,
            std::f64::consts::FRAC_1_SQRT_2,
            std::f64::consts::FRAC_1_SQRT_2,
        ],
        QuatInterp::CubicHermite,
    )
    .unwrap();
    let _quat_track = doc.add_track(None, TrackKind::Quat(quat)).unwrap();

    let clip_track = doc
        .add_track(None, TrackKind::Clip(ClipTrack::default()))
        .unwrap();
    let mut clip = Clip::new(
        TickRange::try_new(Tick(12_000), Tick(72_000)).unwrap(),
        Tick::ZERO,
        FrameRate::try_new(24, 1).unwrap(),
        PayloadId(77),
    )
    .unwrap();
    clip.fades = ClipFades {
        incoming: Some(FadeEnvelope {
            start: Tick::ZERO,
            duration: Tick(6_000),
            curve: FadeCurve::SmoothStep,
        }),
        outgoing: Some(FadeEnvelope {
            start: Tick(54_000),
            duration: Tick(6_000),
            curve: FadeCurve::Linear,
        }),
    };
    let clip_id = doc.add_clip(clip_track, clip).unwrap();

    let marker_track = doc
        .add_track(None, TrackKind::Marker(MarkerTrack::default()))
        .unwrap();
    doc.set_track_properties(
        marker_track,
        TrackProperties {
            name: "Sections".into(),
            flags: TrackFlags::RULER_PINNED,
            ..Default::default()
        },
    )
    .unwrap();
    let marker_id = doc
        .add_marker(
            marker_track,
            Marker::new(
                TickRange::try_new(Tick(18_000), Tick(36_000)).unwrap(),
                PayloadId(5),
                "Verse".into(),
            ),
        )
        .unwrap();

    let seed_session = DopesheetSession::from_doc(doc, Viewport2D::default()).unwrap();
    let archive = seed_session.encode_binary().unwrap();
    assert!(archive.len() > DSBIN_HEADER_LEN);
    assert_eq!(&archive[..4], &DSBIN_MAGIC);
    assert_eq!(u16::from_le_bytes([archive[4], archive[5]]), DSBIN_VERSION);

    // Bounded host limits intersected with DecodeLimits::default() via tighten_decode_limits.
    let host_limits = DecodeLimits {
        max_input_bytes: 64 * 1024,
        max_tracks: 64,
        max_total_keys: 1024,
        max_total_clips: 128,
        max_total_markers: 128,
        max_modifiers_per_track: 16,
        max_string_bytes: 512,
        max_peak_memory_bytes: 512 * 1024,
        max_validation_work_units: 50_000,
    };
    let tight = tighten_decode_limits(DecodeLimits::default(), host_limits);
    assert_eq!(
        tight,
        tighten_decode_limits(host_limits, DecodeLimits::default())
    );

    // 1. Clean round-trip verification of all v2 companion sections.
    let decoded = DopesheetSession::decode_binary(&archive, tight).unwrap();
    let ddoc = decoded.doc();
    let decoded_curve = ddoc.curve_track(curve_track).unwrap();
    assert_eq!(decoded_curve.times().len(), 5);
    assert_eq!(decoded_curve.key_type(k0), KeyframeType::Keyframe);
    assert_eq!(decoded_curve.key_type(k1), KeyframeType::Breakdown);
    assert_eq!(decoded_curve.key_type(k2), KeyframeType::Extreme);
    assert_eq!(decoded_curve.key_type(k3), KeyframeType::Jitter);
    assert_eq!(decoded_curve.key_type(k4), KeyframeType::MovingHold);
    assert_eq!(
        decoded_curve.key(k1).unwrap().tangent.flags,
        TangentFlags::WEIGHTED
    );
    assert_eq!(
        decoded_curve.key(k2).unwrap().tangent.flags,
        TangentFlags::WEIGHTED | TangentFlags::MIRRORED_WEIGHT
    );
    assert_eq!(
        ddoc.payload_meta()
            .get(PayloadMetaKey::Track(disc_track, PayloadId(10)))
            .map(|m| m.label.as_str()),
        Some("Idle")
    );
    assert_eq!(
        ddoc.payload_meta()
            .get(PayloadMetaKey::Track(disc_track, PayloadId(20)))
            .map(|m| m.label.as_str()),
        Some("Jump")
    );
    let decoded_clip = ddoc.clip(clip_id).unwrap();
    assert!(decoded_clip.fades.incoming.is_some());
    assert!(decoded_clip.fades.outgoing.is_some());
    assert!(
        ddoc.track(marker_track)
            .unwrap()
            .properties()
            .flags
            .contains(TrackFlags::RULER_PINNED)
    );
    assert_eq!(ddoc.marker(marker_id).unwrap().label.as_str(), "Verse");
    let reencoded = decoded.encode_binary().unwrap();
    assert!(DopesheetSession::decode_binary(&reencoded, tight).is_ok());

    // 2. Budget tightening monotonicity: every tightened dimension below seed demand rejects.
    let too_tight_cases = [
        DecodeLimits {
            max_input_bytes: archive.len() - 1,
            ..tight
        },
        DecodeLimits {
            max_tracks: 2,
            ..tight
        },
        DecodeLimits {
            max_total_keys: 2,
            ..tight
        },
        DecodeLimits {
            max_total_clips: 0,
            ..tight
        },
        DecodeLimits {
            max_total_markers: 0,
            ..tight
        },
        DecodeLimits {
            max_string_bytes: 2,
            ..tight
        },
        DecodeLimits {
            max_peak_memory_bytes: 64,
            ..tight
        },
        DecodeLimits {
            max_validation_work_units: 1,
            ..tight
        },
    ];
    for stricter in too_tight_cases {
        let intersected = tighten_decode_limits(tight, stricter);
        assert!(
            DopesheetSession::decode_binary(&archive, intersected).is_err(),
            "stricter limit must reject seed archive: {intersected:?}",
        );
    }

    // 3. Exhaustive header/prefix truncations + raw byte-flip sweep (must reject without panic).
    for cut in 0..archive.len() {
        assert!(
            DopesheetSession::decode_binary(&archive[..cut], tight).is_err(),
            "truncated .dsbin at byte {cut} must fail cleanly",
        );
    }
    for idx in 0..archive.len() {
        let mut flipped = archive.clone();
        flipped[idx] ^= 0x55;
        assert!(
            DopesheetSession::decode_binary(&flipped, tight).is_err(),
            "raw bit-flipped .dsbin at byte {idx} must be rejected by CRC or framing",
        );
    }

    // 4. CRC-repaired deep payload mutations (penetrates past CRC-32 into every v2 section parser)
    // plus explicit bad-version and huge-count DoS payloads.
    for bad_ver in [0u16, 1, 3, u16::MAX] {
        let mut wrong_ver = archive.clone();
        wrong_ver[4..6].copy_from_slice(&bad_ver.to_le_bytes());
        repair_dsbin_envelope(&mut wrong_ver);
        assert!(DopesheetSession::decode_binary(&wrong_ver, tight).is_err());
    }
    let mut huge_sections = Vec::with_capacity(DSBIN_HEADER_LEN + 32);
    huge_sections.extend_from_slice(&DSBIN_MAGIC);
    huge_sections.extend_from_slice(&DSBIN_VERSION.to_le_bytes());
    huge_sections.extend_from_slice(&0u16.to_le_bytes());
    huge_sections.extend_from_slice(&0u32.to_le_bytes());
    huge_sections.extend_from_slice(&0u32.to_le_bytes());
    huge_sections.extend_from_slice(&u32::MAX.to_le_bytes());
    huge_sections.extend_from_slice(&[0xffu8; 28]);
    repair_dsbin_envelope(&mut huge_sections);
    assert!(DopesheetSession::decode_binary(&huge_sections, tight).is_err());

    let step = (archive.len() / 96).max(1);
    for idx in (DSBIN_HEADER_LEN..archive.len()).step_by(step) {
        for mask in [0x01u8, 0x80, 0xff] {
            let mut mutated = archive.clone();
            mutated[idx] ^= mask;
            repair_dsbin_envelope(&mut mutated);
            let _ = DopesheetSession::decode_binary(&mutated, tight);
        }
    }

    // 5. Adversarial oversized-count / random PRNG payloads under tightened memory/work budgets.
    let mut state = 0xd5b1_0007_cafe_4242u64;
    for round in 0..192u32 {
        state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        let len = ((state >> 48) as usize % 256) + 1;
        let mut payload = Vec::with_capacity(DSBIN_HEADER_LEN + len);
        if round % 3 == 0 {
            // Completely unstructured random bytes.
            for _ in 0..len {
                state = state
                    .wrapping_mul(6_364_136_223_846_793_005)
                    .wrapping_add(1_442_695_040_888_963_407);
                payload.push((state >> 56) as u8);
            }
        } else {
            // Valid magic + v2 header + repaired CRC over adversarial/mutated body.
            payload.extend_from_slice(&DSBIN_MAGIC);
            payload.extend_from_slice(&DSBIN_VERSION.to_le_bytes());
            payload.extend_from_slice(&0u16.to_le_bytes());
            payload.extend_from_slice(&(len as u32).to_le_bytes());
            payload.extend_from_slice(&0u32.to_le_bytes());
            if round % 3 == 1 {
                // Splice valid prefix with 0xFF/random tail to stress varint/count bounds.
                let prefix_len = (len / 2).min(archive.len().saturating_sub(DSBIN_HEADER_LEN));
                payload
                    .extend_from_slice(&archive[DSBIN_HEADER_LEN..DSBIN_HEADER_LEN + prefix_len]);
                for i in prefix_len..len {
                    state = state
                        .wrapping_mul(6_364_136_223_846_793_005)
                        .wrapping_add(1_442_695_040_888_963_407);
                    payload.push(if i % 4 == 0 {
                        0xff
                    } else {
                        (state >> 56) as u8
                    });
                }
            } else {
                for _ in 0..len {
                    state = state
                        .wrapping_mul(6_364_136_223_846_793_005)
                        .wrapping_add(1_442_695_040_888_963_407);
                    payload.push((state >> 56) as u8);
                }
            }
            repair_dsbin_envelope(&mut payload);
        }
        let _ = DopesheetSession::decode_binary(&payload, tight);
    }
}

#[test]
fn devtools_draft_parser_corpus_and_prng_sweep() {
    let over_limit = vec![0x55u8; MAX_INPUT_BYTES + 1];
    assert!(devtools_draft_parser(&over_limit).is_none());
    assert!(devtools_draft_parser(&[]).is_none());

    for seed in [
        include_bytes!("../corpus/devtools_draft_parser/all_value_kinds.bin").as_slice(),
        include_bytes!("../corpus/devtools_draft_parser/perf_u64_max_zoom.bin").as_slice(),
        include_bytes!("../corpus/devtools_draft_parser/snapshot_unbalanced_secret.bin").as_slice(),
    ] {
        let report = devtools_draft_parser(seed).expect("devtools seed runs");
        assert!(report.draft_attempts >= 1, "{report:?}");
        assert!(report.perf_frames >= 1, "{report:?}");
        assert!(report.flame_ops >= 4, "{report:?}");
        assert!(report.latency_samples >= 1, "{report:?}");
        assert!(report.snapshot_marks <= 512, "{report:?}");
    }

    let snapshot_seed =
        include_bytes!("../corpus/devtools_draft_parser/snapshot_unbalanced_secret.bin");
    let snap_report = devtools_draft_parser(snapshot_seed).expect("snapshot seed runs");
    assert!(
        snap_report.snapshot_truncated && snap_report.snapshot_marks == 512,
        "snapshot seed must exercise CAPACITY=512 truncation: {snap_report:?}"
    );

    let mut state = 0xde77_0015_cafe_1337u64;
    for _ in 0..32 {
        let mut buf = Vec::with_capacity(64);
        for _ in 0..64 {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            buf.push((state >> 56) as u8);
        }
        let report = devtools_draft_parser(&buf).expect("prng devtools buffer runs");
        assert!(report.draft_attempts >= 1);
    }
}

#[test]
fn inspector_stateful_corpus_and_prng_sweep() {
    let over_limit = vec![0x66u8; MAX_INPUT_BYTES + 1];
    assert!(inspector_stateful(&over_limit).is_none());
    assert!(inspector_stateful(&[]).is_none());

    for seed in [
        include_bytes!("../corpus/inspector_stateful/heterogeneous_collections.bin").as_slice(),
        include_bytes!("../corpus/inspector_stateful/color_okhsl_hex_nan.bin").as_slice(),
        include_bytes!("../corpus/inspector_stateful/unicode_filter_assets.bin").as_slice(),
    ] {
        let report = inspector_stateful(seed).expect("inspector seed runs");
        assert!(report.color_ops >= 1, "{report:?}");
        assert!(
            report.controller_ops
                + report.undo_redos
                + report.soft_bound_checks
                + report.asset_ops
                + report.filter_ops
                >= 1,
            "{report:?}"
        );
    }

    let mut state = 0x1a5b_ec70_beef_2027u64;
    for _ in 0..48 {
        let mut buf = Vec::with_capacity(96);
        for _ in 0..96 {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            buf.push((state >> 56) as u8);
        }
        let report = inspector_stateful(&buf).expect("prng inspector buffer runs");
        assert!(report.color_ops >= 1);
    }
}

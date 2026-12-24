#![forbid(unsafe_code)]

use std::{cell::RefCell, collections::BTreeMap};

use fret_data::{
    LiveOpsAssetDigest, LiveOpsBudget, LiveOpsError, LiveOpsOverlay, LiveOpsPatchEntry,
    LiveOpsPatchManifest, LiveOpsReloadPlan,
    LiveOpsResourceClass::{self, Font, Texture, Theme, Translation},
    asset::{AssetBytes, AssetUri},
    runtime::MountedBundle,
};

fn entry(uri: &str, class: LiveOpsResourceClass, bytes: &[u8]) -> LiveOpsPatchEntry {
    LiveOpsPatchEntry::from_payload(AssetUri::new(uri).unwrap(), class, bytes)
}

#[test]
fn liveops_budget_tightening_is_monotonic_and_order_independent() {
    let default = LiveOpsBudget::default();
    let a = default
        .with_max_entries(4)
        .with_max_entry_bytes(80)
        .with_max_total_bytes(150)
        .with_allowed_classes([Texture, Font, Theme]);
    let b = default
        .with_max_entries(3)
        .with_max_entry_bytes(100)
        .with_max_total_bytes(120)
        .with_allowed_classes([Texture, Font, Translation]);
    let c = default
        .with_max_entries(9)
        .with_max_entry_bytes(50)
        .with_max_total_bytes(200)
        .with_allowed_classes([Theme, Font]);
    let combined = a.tighten(&b).tighten(&c);
    assert_eq!(a.tighten(&a), a);
    assert_eq!(a.tighten(&b), b.tighten(&a));
    assert_eq!(combined, a.tighten(&b.tighten(&c)));
    assert_eq!(combined, c.tighten(&a).tighten(&b));
    assert_eq!(combined.tighten(&default), combined);
    assert_eq!(combined.tighten(&combined), combined);
    assert_eq!(combined.max_entries(), 3);
    assert_eq!(combined.max_entry_bytes(), 50);
    assert_eq!(combined.max_total_bytes(), 120);
    assert_eq!(
        LiveOpsResourceClass::ALL.map(|class| combined.allows(class)),
        [false, true, false, false]
    );
    for bound in [a, b, c, default] {
        assert!(combined.max_entries() <= bound.max_entries());
        assert!(combined.max_entry_bytes() <= bound.max_entry_bytes());
        assert!(combined.max_total_bytes() <= bound.max_total_bytes());
        assert_eq!(
            combined.allowed_classes() & bound.allowed_classes(),
            combined.allowed_classes()
        );
    }
}

#[test]
fn liveops_digest_round_trips_sha256_hex() {
    const HEX: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
    let digest = LiveOpsAssetDigest::from_bytes(b"abc");
    assert_eq!(digest.to_hex(), HEX);
    assert_eq!(digest.as_bytes(), &fret_data::sha256_digest(b"abc"));
    assert_eq!(LiveOpsAssetDigest::from_hex(HEX), Ok(digest));
    assert_eq!(
        LiveOpsAssetDigest::from_hex(&HEX.to_uppercase()),
        Ok(digest)
    );
    for invalid in [
        HEX[..63].to_owned(),
        format!("{HEX}0"),
        "xx".repeat(32),
        "é".repeat(32),
    ] {
        assert_eq!(
            LiveOpsAssetDigest::from_hex(&invalid),
            Err(LiveOpsError::InvalidHexDigest)
        );
    }
}

#[test]
fn prepare_and_commit_publish_all_resource_classes_canonically() {
    let entries = [
        entry("b.rgba", Texture, b"texture"),
        entry("d.ttf", Font, b"font"),
        entry("c.ftl", Translation, b"translation").with_label("en"),
        entry("a.theme", Theme, b"theme").with_label("hud"),
        entry("e.rgba", Texture, b"texture"),
    ];
    let manifest = LiveOpsPatchManifest::new(9, entries.clone())
        .unwrap()
        .with_expected_base_generation(7);
    let digest = manifest.manifest_digest();
    assert_eq!(manifest.target_generation(), 9);
    assert_eq!(manifest.expected_base_generation(), Some(7));
    assert_eq!(
        digest,
        LiveOpsPatchManifest::new(9, entries.iter().rev().cloned())
            .unwrap()
            .with_expected_base_generation(7)
            .manifest_digest()
    );
    assert_ne!(
        digest,
        LiveOpsPatchManifest::new(9, entries.clone())
            .unwrap()
            .manifest_digest()
    );
    assert_ne!(
        digest,
        LiveOpsPatchManifest::new(10, entries.clone())
            .unwrap()
            .with_expected_base_generation(7)
            .manifest_digest()
    );
    assert_ne!(
        digest,
        LiveOpsPatchManifest::new(9, entries.clone())
            .unwrap()
            .with_expected_base_generation(8)
            .manifest_digest()
    );
    let mut relabeled = entries.clone();
    relabeled[0] = relabeled[0].clone().with_label("");
    assert_ne!(
        digest,
        LiveOpsPatchManifest::new(9, relabeled)
            .unwrap()
            .with_expected_base_generation(7)
            .manifest_digest()
    );

    let payloads: BTreeMap<_, _> = entries
        .iter()
        .map(|entry| {
            let bytes = match entry.class() {
                Texture => b"texture".as_slice(),
                Font => b"font",
                Translation => b"translation",
                Theme => b"theme",
            };
            (entry.uri().clone(), bytes)
        })
        .collect();
    let mut live = LiveOpsOverlay::new(7);
    let prepared = live
        .prepare(
            manifest,
            |uri| payloads.get(uri).copied().map(AssetBytes::Static),
            &LiveOpsBudget::default(),
        )
        .unwrap();
    assert!(entries.iter().all(|entry| live.get(entry.uri()).is_none()));
    let receipt = live.commit(prepared);
    assert_eq!(receipt.source_generation(), 7);
    assert_eq!(receipt.committed_generation(), 9);
    assert_eq!(receipt.manifest_digest(), digest);
    assert_eq!(receipt.changed_classes(), LiveOpsResourceClass::ALL);
    assert!(receipt.applied_uris().iter().eq(payloads.keys()));
    assert!(!receipt.rolled_back());
    assert_eq!(receipt.failure(), None);
    assert_eq!(live.generation(), 9);
    assert_eq!(live.last_receipt(), Some(&receipt));
    for (uri, bytes) in payloads {
        assert_eq!(live.get(&uri).unwrap().as_ref(), bytes);
    }
}

#[test]
fn generation_fences_reject_stale_mismatched_and_replayed_patches() {
    let item = entry("theme", Theme, b"theme");
    let mut live = LiveOpsOverlay::new(3);
    let budget = LiveOpsBudget::default();
    for (target, base, error) in [
        (
            2,
            3,
            LiveOpsError::GenerationNotAdvancing {
                current: 3,
                target: 2,
            },
        ),
        (
            3,
            3,
            LiveOpsError::GenerationNotAdvancing {
                current: 3,
                target: 3,
            },
        ),
        (
            4,
            2,
            LiveOpsError::GenerationMismatch {
                expected: 2,
                actual: 3,
            },
        ),
    ] {
        let manifest = LiveOpsPatchManifest::new(target, [item.clone()])
            .unwrap()
            .with_expected_base_generation(base);
        assert_eq!(
            live.prepare(
                manifest,
                |_| panic!("invalid generations must precede reads"),
                &budget
            )
            .unwrap_err(),
            error
        );
        assert!(live.get(item.uri()).is_none());
        assert!(live.last_receipt().is_none());
    }
    let manifest = LiveOpsPatchManifest::new(4, [item.clone()])
        .unwrap()
        .with_expected_base_generation(3);
    let prepared = live
        .prepare(
            manifest.clone(),
            |_| Some(AssetBytes::Static(b"theme")),
            &budget,
        )
        .unwrap();
    let receipt = live.commit(prepared);
    assert_eq!(
        live.prepare(manifest, |_| panic!("replay must precede reads"), &budget)
            .unwrap_err(),
        LiveOpsError::GenerationNotAdvancing {
            current: 4,
            target: 4
        }
    );
    assert_eq!(live.last_receipt(), Some(&receipt));
    assert_eq!(live.get(item.uri()).unwrap().as_ref(), b"theme");
}

#[test]
fn prepared_patch_cannot_publish_after_the_base_moves() {
    let mut live = LiveOpsOverlay::default();
    let prepare = |live: &LiveOpsOverlay, generation, bytes: &'static [u8]| {
        live.prepare(
            LiveOpsPatchManifest::new(generation, [entry("atlas", Texture, bytes)]).unwrap(),
            |_| Some(AssetBytes::Static(bytes)),
            &LiveOpsBudget::default(),
        )
        .unwrap()
    };
    let first = prepare(&live, 1, b"new");
    let stale = prepare(&live, 2, b"stale");
    live.commit(first);
    let receipt = live.commit_with(
        stale,
        |_| panic!("stale preparation must never apply"),
        |_, _, _| panic!("stale preparation must never revert"),
    );
    assert_eq!(
        receipt.failure(),
        Some(&LiveOpsError::GenerationMismatch {
            expected: 0,
            actual: 1
        })
    );
    assert_eq!(receipt.source_generation(), 1);
    assert_eq!(receipt.committed_generation(), 1);
    assert!(receipt.applied_uris().is_empty());
    assert_eq!(
        live.get(&AssetUri::new("atlas").unwrap()).unwrap().as_ref(),
        b"new"
    );
}

#[test]
fn manifest_rejects_empty_and_duplicate_uris() {
    assert_eq!(
        LiveOpsPatchManifest::new(1, []),
        Err(LiveOpsError::EmptyManifest)
    );
    let atlas = entry("ui/atlas.png", Texture, b"rgba");
    let duplicate = entry("ui//./atlas.png", Theme, b"theme");
    assert_eq!(
        LiveOpsPatchManifest::new(1, [atlas.clone(), duplicate]),
        Err(LiveOpsError::DuplicateEntry(atlas.uri().clone()))
    );
}

#[test]
fn prepare_rejects_over_budget_missing_and_corrupt_payloads() {
    let first = entry("a.font", Font, b"font");
    let second = entry("b.theme", Theme, b"theme");
    let uri = second.uri().clone();
    let budget = LiveOpsBudget::default();
    let mut live = LiveOpsOverlay::default();
    let baseline = live
        .prepare(
            LiveOpsPatchManifest::new(1, [first.clone()]).unwrap(),
            |_| Some(AssetBytes::Static(b"font")),
            &budget,
        )
        .unwrap();
    let committed = live.commit(baseline);
    let manifest = LiveOpsPatchManifest::new(2, [first.clone(), second]).unwrap();

    for (budget, error) in [
        (
            budget.with_allowed_classes([Font]),
            LiveOpsError::DisallowedClass {
                uri: uri.clone(),
                class: Theme,
            },
        ),
        (
            budget.with_max_entries(1),
            LiveOpsError::EntryCountExceeded { count: 2, limit: 1 },
        ),
        (
            budget.with_max_entry_bytes(4),
            LiveOpsError::EntryBytesExceeded {
                uri: uri.clone(),
                bytes: 5,
                limit: 4,
            },
        ),
        (
            budget.with_max_total_bytes(8),
            LiveOpsError::TotalBytesExceeded { bytes: 9, limit: 8 },
        ),
    ] {
        assert_eq!(
            live.prepare(
                manifest.clone(),
                |_| panic!("budget must precede reads"),
                &budget
            )
            .unwrap_err(),
            error
        );
    }

    for (payload, error) in [
        (None, LiveOpsError::MissingPayload(uri.clone())),
        (
            Some(b"them".as_slice()),
            LiveOpsError::ByteLengthMismatch {
                uri: uri.clone(),
                expected: 5,
                actual: 4,
            },
        ),
        (
            Some(b"thema".as_slice()),
            LiveOpsError::DigestMismatch {
                uri: uri.clone(),
                expected: LiveOpsAssetDigest::from_bytes(b"theme"),
                actual: LiveOpsAssetDigest::from_bytes(b"thema"),
            },
        ),
    ] {
        let read = |key: &AssetUri| {
            if key == first.uri() {
                Some(AssetBytes::Static(b"font"))
            } else {
                payload.map(AssetBytes::Static)
            }
        };
        assert_eq!(
            live.prepare(manifest.clone(), read, &budget).unwrap_err(),
            error
        );
    }
    assert_eq!(live.generation(), 1);
    assert_eq!(live.last_receipt(), Some(&committed));
    assert_eq!(live.get(first.uri()).unwrap().as_ref(), b"font");
    assert!(live.get(&uri).is_none());
}

#[test]
fn aggregate_budget_rejects_arithmetic_overflow() {
    let first = entry("a.font", Font, b"font");
    let huge = LiveOpsPatchEntry::new(
        AssetUri::new("b.theme").unwrap(),
        Theme,
        LiveOpsAssetDigest::from_bytes(b""),
        usize::MAX,
    );
    let manifest = LiveOpsPatchManifest::new(1, [first, huge]).unwrap();
    let budget = LiveOpsBudget::default()
        .with_max_entry_bytes(usize::MAX)
        .with_max_total_bytes(usize::MAX);
    assert_eq!(
        LiveOpsOverlay::default()
            .prepare(manifest, |_| panic!("overflow must precede reads"), &budget)
            .unwrap_err(),
        LiveOpsError::TotalBytesExceeded {
            bytes: usize::MAX,
            limit: usize::MAX
        }
    );
}

#[test]
fn apply_failure_reverts_successful_entries_in_reverse_order() {
    let first = entry("a.texture", Texture, b"new");
    let second = entry("b.font", Font, b"new");
    let third = entry("c.theme", Theme, b"new");
    let budget = LiveOpsBudget::default();

    for fail_revert in [false, true] {
        let mut live = LiveOpsOverlay::default();
        let initial = entry("a.texture", Texture, b"old");
        let prepared = live
            .prepare(
                LiveOpsPatchManifest::new(1, [initial]).unwrap(),
                |_| Some(AssetBytes::Static(b"old")),
                &budget,
            )
            .unwrap();
        live.commit(prepared);
        let host = RefCell::new(BTreeMap::from([(first.uri().clone(), b"old".to_vec())]));
        let mut reapplied = Vec::new();
        let mut reverted = Vec::new();
        let prepared = live
            .prepare(
                LiveOpsPatchManifest::new(2, [third.clone(), first.clone(), second.clone()])
                    .unwrap(),
                |_| Some(AssetBytes::Static(b"new")),
                &budget,
            )
            .unwrap();
        let receipt = live.commit_with(
            prepared,
            |staged| {
                let uri = staged.entry().uri();
                reapplied.push(uri.clone());
                if uri == third.uri() {
                    return Err("publication rejected".into());
                }
                host.borrow_mut()
                    .insert(uri.clone(), staged.bytes().as_ref().to_vec());
                Ok(())
            },
            |uri, class, prior| {
                reverted.push((uri.clone(), class));
                if let Some(prior) = prior {
                    host.borrow_mut()
                        .insert(uri.clone(), prior.as_ref().to_vec());
                } else if fail_revert {
                    return Err("removal rejected".into());
                } else {
                    host.borrow_mut().remove(uri);
                }
                Ok(())
            },
        );
        assert_eq!(
            reapplied,
            [
                first.uri().clone(),
                second.uri().clone(),
                third.uri().clone()
            ]
        );
        assert_eq!(
            reverted,
            [(second.uri().clone(), Font), (first.uri().clone(), Texture)]
        );
        assert_eq!(receipt.applied_uris(), &reapplied[..2]);
        assert!(receipt.rolled_back());
        assert_eq!(receipt.committed_generation(), receipt.source_generation());
        assert_eq!(
            receipt.failure(),
            Some(&LiveOpsError::ApplyFailed {
                uri: third.uri().clone(),
                class: Theme,
                detail: "publication rejected".into(),
            })
        );
        if fail_revert {
            assert_eq!(
                receipt.rollback_failures(),
                [LiveOpsError::RollbackFailed {
                    uri: second.uri().clone(),
                    class: Font,
                    detail: "removal rejected".into(),
                }]
            );
        } else {
            assert!(receipt.rollback_failures().is_empty());
        }
        assert!(receipt.changed_classes().is_empty());
        assert_eq!(live.generation(), 1);
        assert_eq!(live.get(first.uri()).unwrap().as_ref(), b"old");
        assert!(live.get(second.uri()).is_none());
        assert!(live.get(third.uri()).is_none());
        assert_eq!(live.last_receipt(), Some(&receipt));
        assert_eq!(host.borrow().get(first.uri()).unwrap(), b"old");
        assert_eq!(host.borrow().contains_key(second.uri()), fail_revert);
        assert_eq!(
            MountedBundle::liveops_reload_plan(&receipt),
            LiveOpsReloadPlan::default()
        );
    }
}

#[test]
fn mounted_bundle_maps_committed_classes_to_resource_refreshes() {
    let mut live = LiveOpsOverlay::default();
    for (index, class) in LiveOpsResourceClass::ALL.into_iter().enumerate() {
        let manifest = LiveOpsPatchManifest::new(
            index as u64 + 1,
            [entry(&format!("resource-{index}"), class, b"data")],
        )
        .unwrap();
        let transaction = live
            .prepare(
                manifest,
                |_| Some(AssetBytes::Static(b"data")),
                &LiveOpsBudget::default(),
            )
            .unwrap();
        let plan = MountedBundle::liveops_reload_plan(&live.commit(transaction));
        assert_eq!(plan.refresh_textures(), class == Texture);
        assert_eq!(plan.invalidate_font_metrics(), class == Font);
        assert_eq!(plan.refresh_translations(), class == Translation);
        assert_eq!(plan.reload_theme(), class == Theme);
    }
}

#[test]
fn prepared_transaction_rejects_cross_overlay_commit_at_same_generation() {
    let budget = LiveOpsBudget::default();
    let item = entry("hud/atlas.png", Texture, b"rgba");
    for (overlay_a, mut overlay_b, target) in [
        (LiveOpsOverlay::new(5), LiveOpsOverlay::new(5), 6),
        (LiveOpsOverlay::default(), LiveOpsOverlay::default(), 1),
    ] {
        let base = overlay_b.generation();
        let manifest = LiveOpsPatchManifest::new(target, [item.clone()])
            .unwrap()
            .with_expected_base_generation(base);
        let prepared = overlay_a
            .prepare(manifest, |_| Some(AssetBytes::Static(b"rgba")), &budget)
            .unwrap();
        let receipt = overlay_b.commit_with(
            prepared,
            |_| panic!("foreign overlay transaction must never apply"),
            |_, _, _| panic!("foreign overlay transaction must never revert"),
        );
        assert!(receipt.rolled_back());
        assert_eq!(receipt.failure(), Some(&LiveOpsError::OverlayMismatch));
        assert_eq!(receipt.source_generation(), base);
        assert_eq!(receipt.committed_generation(), base);
        assert!(receipt.applied_uris().is_empty());
        assert!(receipt.changed_classes().is_empty());
        assert_eq!(overlay_b.generation(), base);
        assert!(overlay_b.get(item.uri()).is_none());
        assert!(overlay_b.entry_class(item.uri()).is_none());
        assert_eq!(overlay_b.last_receipt(), Some(&receipt));
    }
}

#[test]
fn live_overlay_tracks_entry_class_and_rejects_class_mutation() {
    let budget = LiveOpsBudget::default();
    let mut live = LiveOpsOverlay::default();
    let uri = AssetUri::new("hud/panel.png").unwrap();
    let initial = LiveOpsPatchManifest::new(1, [entry(uri.as_str(), Texture, b"rgba")]).unwrap();
    let prepared = live
        .prepare(initial, |_| Some(AssetBytes::Static(b"rgba")), &budget)
        .unwrap();
    let committed = live.commit(prepared);
    assert_eq!(committed.failure(), None);
    assert_eq!(live.entry_class(&uri), Some(Texture));
    assert_eq!(live.get(&uri).unwrap().as_ref(), b"rgba");

    let conflicting = LiveOpsPatchManifest::new(2, [entry(uri.as_str(), Theme, b"theme")]).unwrap();
    assert_eq!(
        live.prepare(
            conflicting,
            |_| panic!("class mismatch must precede payload reads"),
            &budget,
        )
        .unwrap_err(),
        LiveOpsError::ResourceClassMismatch {
            uri: uri.clone(),
            existing: Texture,
            requested: Theme,
        }
    );
    assert_eq!(live.generation(), 1);
    assert_eq!(live.entry_class(&uri), Some(Texture));
    assert_eq!(live.get(&uri).unwrap().as_ref(), b"rgba");
    assert_eq!(live.last_receipt(), Some(&committed));

    // Also verify commit_with re-checks class immutability if host recovery changed an entry class
    // at the same generation.
    let resynced_uri = AssetUri::new("hud/shared.asset").unwrap();
    let prepared_as_theme = live
        .prepare(
            LiveOpsPatchManifest::new(2, [entry(resynced_uri.as_str(), Theme, b"theme")]).unwrap(),
            |_| Some(AssetBytes::Static(b"theme")),
            &budget,
        )
        .unwrap();
    live.acknowledge_recovery(
        1,
        [
            (uri.clone(), Texture, AssetBytes::Static(b"rgba")),
            (resynced_uri.clone(), Texture, AssetBytes::Static(b"tex")),
        ],
    )
    .unwrap();
    let receipt = live.commit_with(
        prepared_as_theme,
        |_| panic!("class-mismatched commit must never apply"),
        |_, _, _| panic!("class-mismatched commit must never revert"),
    );
    assert!(receipt.rolled_back());
    assert_eq!(
        receipt.failure(),
        Some(&LiveOpsError::ResourceClassMismatch {
            uri: resynced_uri.clone(),
            existing: Texture,
            requested: Theme,
        })
    );
    assert_eq!(live.generation(), 1);
    assert_eq!(live.entry_class(&resynced_uri), Some(Texture));
    assert_eq!(live.get(&resynced_uri).unwrap().as_ref(), b"tex");
}

#[test]
fn rollback_failure_quarantines_overlay_until_host_acknowledges_recovery() {
    let budget = LiveOpsBudget::default();
    let mut live = LiveOpsOverlay::default();
    let first = entry("a.texture", Texture, b"old");
    let second = entry("b.font", Font, b"new-font");
    let third = entry("c.theme", Theme, b"new-theme");
    let initial = live
        .prepare(
            LiveOpsPatchManifest::new(1, [first.clone()]).unwrap(),
            |_| Some(AssetBytes::Static(b"old")),
            &budget,
        )
        .unwrap();
    live.commit(initial);
    assert!(!live.needs_recovery());

    let pre_prepared = live
        .prepare(
            LiveOpsPatchManifest::new(2, [entry("d.theme", Theme, b"later")]).unwrap(),
            |_| Some(AssetBytes::Static(b"later")),
            &budget,
        )
        .unwrap();
    let failing = live
        .prepare(
            LiveOpsPatchManifest::new(
                2,
                [
                    entry("a.texture", Texture, b"new-tex"),
                    second.clone(),
                    third.clone(),
                ],
            )
            .unwrap(),
            |uri| {
                if uri == first.uri() {
                    Some(AssetBytes::Static(b"new-tex"))
                } else if uri == second.uri() {
                    Some(AssetBytes::Static(b"new-font"))
                } else {
                    Some(AssetBytes::Static(b"new-theme"))
                }
            },
            &budget,
        )
        .unwrap();
    let receipt = live.commit_with(
        failing,
        |staged| {
            if staged.entry().uri() == third.uri() {
                Err("theme rejected".into())
            } else {
                Ok(())
            }
        },
        |uri, _, _| {
            if uri == second.uri() {
                Err("font revert failed".into())
            } else {
                Ok(())
            }
        },
    );
    assert!(receipt.rolled_back());
    assert_eq!(receipt.rollback_failures().len(), 1);
    assert!(live.needs_recovery());
    assert_eq!(live.generation(), 1);

    assert_eq!(
        live.prepare(
            LiveOpsPatchManifest::new(2, [entry("e.theme", Theme, b"blocked")]).unwrap(),
            |_| panic!("quarantined overlay must refuse prepare before reads"),
            &budget,
        )
        .unwrap_err(),
        LiveOpsError::RecoveryRequired { generation: 1 }
    );
    let blocked_commit = live.commit_with(
        pre_prepared,
        |_| panic!("quarantined overlay must never apply"),
        |_, _, _| panic!("quarantined overlay must never revert"),
    );
    assert!(blocked_commit.rolled_back());
    assert_eq!(
        blocked_commit.failure(),
        Some(&LiveOpsError::RecoveryRequired { generation: 1 })
    );
    assert!(blocked_commit.applied_uris().is_empty());
    assert!(live.needs_recovery());

    assert_eq!(
        live.acknowledge_recovery(0, []),
        Err(LiveOpsError::GenerationNotAdvancing {
            current: 1,
            target: 0,
        })
    );
    assert!(live.needs_recovery());
    assert_eq!(
        live.acknowledge_recovery(
            2,
            [
                (first.uri().clone(), Texture, AssetBytes::Static(b"one")),
                (first.uri().clone(), Texture, AssetBytes::Static(b"two")),
            ],
        ),
        Err(LiveOpsError::DuplicateEntry(first.uri().clone()))
    );
    assert!(live.needs_recovery());

    live.acknowledge_recovery(
        2,
        [
            (first.uri().clone(), Texture, AssetBytes::Static(b"clean")),
            (second.uri().clone(), Font, AssetBytes::Static(b"resynced")),
        ],
    )
    .unwrap();
    assert!(!live.needs_recovery());
    assert_eq!(live.generation(), 2);
    assert_eq!(live.get(first.uri()).unwrap().as_ref(), b"clean");
    assert_eq!(live.entry_class(first.uri()), Some(Texture));
    assert_eq!(live.get(second.uri()).unwrap().as_ref(), b"resynced");
    assert_eq!(live.entry_class(second.uri()), Some(Font));

    let resumed = live
        .prepare(
            LiveOpsPatchManifest::new(3, [entry("a.texture", Texture, b"v3")]).unwrap(),
            |_| Some(AssetBytes::Static(b"v3")),
            &budget,
        )
        .unwrap();
    let resumed_receipt = live.commit(resumed);
    assert_eq!(resumed_receipt.failure(), None);
    assert!(!resumed_receipt.rolled_back());
    assert_eq!(resumed_receipt.committed_generation(), 3);
    assert_eq!(live.generation(), 3);
    assert_eq!(live.get(first.uri()).unwrap().as_ref(), b"v3");
}

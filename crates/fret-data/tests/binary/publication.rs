use std::{
    num::NonZeroU32,
    panic::{AssertUnwindSafe, catch_unwind},
};

use fret_core::{ChangeSource, EventKind, NodeId, NodeKind, NodeStyle, UiTree};
use fret_data::{
    DataStore, GpuAdmissionResource, GpuSurfaceBounds, MountId, MountProfile, SandboxPolicy,
    UiValue, ValidationIssue, ValidationKind,
    i18n::{L10nRequest, Localizer},
    patch::{CompiledBundleOptions, EnvironmentScope, MountOptions},
    runtime::MountedBundle,
};

use super::module;

const GPU: &[u8] = include_bytes!("fixtures/gpu.fretb");
const WITHOUT_BLUR: &[u8] = include_bytes!("fixtures/gpu_without_blur.fretb");

#[test]
fn portable_parse_limits_match_the_source_budgets() {
    use fret_data::ParseLimits;
    const STANDARD: ParseLimits = ParseLimits::new(8 * 1024 * 1024, 128, 128);
    assert_eq!(ParseLimits::default(), STANDARD);
    let tighter = STANDARD.with(|limits| limits.max_depth = 32);
    assert_eq!(
        (tighter.max_bytes, tighter.max_depth, tighter.max_errors),
        (8 * 1024 * 1024, 32, 128)
    );
}

#[test]
fn surface_proofs_require_positive_dimensions_and_finite_positive_scale() {
    for extent in [[0, 1], [1, 0], [0, 0]] {
        assert!(GpuSurfaceBounds::new(extent, 1.0, NonZeroU32::MIN).is_none());
    }
    for scale in [0.0, -1.0, f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
        assert!(GpuSurfaceBounds::new([1, 1], scale, NonZeroU32::MIN).is_none());
    }
    let bounds = GpuSurfaceBounds::new([1, 2], 0.5, NonZeroU32::MIN).unwrap();
    assert_eq!(bounds.attachment_extent(), [1, 2]);
    assert_eq!(bounds.max_scale(), 0.5);
    assert_eq!(bounds.max_samples_per_pixel(), NonZeroU32::MIN);
}

fn sandbox(name: &str, bounds: GpuSurfaceBounds) -> CompiledBundleOptions {
    let namespace = MountId(name.into());
    let mut policy = SandboxPolicy::for_mount(namespace.clone());
    policy.gpu_surface = Some(bounds);
    CompiledBundleOptions::default().with(|options| {
        options.profile = MountProfile::sandboxed(policy);
        options.namespace = Some(namespace);
    })
}

fn gpu_mount(
    tree: &mut UiTree,
    store: &mut DataStore,
    surface: NodeId,
    name: &str,
    entry: &str,
    bounds: GpuSurfaceBounds,
) -> Result<MountedBundle, fret_data::BlueprintError> {
    module(GPU, sandbox(name, bounds)).mount(
        tree,
        store,
        entry,
        MountOptions::default().with(|options| {
            options.namespace = Some(MountId(name.into()));
            options.environment = EnvironmentScope::Shared(surface);
        }),
    )
}

#[test]
fn simultaneous_mounts_reserve_both_surface_and_device_quotas_before_commit() {
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let [surface, other_surface] = [(); 2].map(|_| tree.spawn(NodeKind::Box, NodeStyle::default()));
    let bounds =
        GpuSurfaceBounds::new([500, 500], 2.0, NonZeroU32::MIN).expect("valid GPU surface bounds");
    let limits = SandboxPolicy::for_mount(MountId("mod.gpu".into()))
        .limits
        .gpu
        .with(|options| options.max_offscreen_megapixels = 1);
    store
        .set_gpu_surface_limits(&tree, surface, limits)
        .unwrap();
    let mut mounted = gpu_mount(
        &mut tree, &mut store, surface, "mod.gpu", "Isolated", bounds,
    )
    .unwrap();
    assert_eq!(mounted.gpu_admission_budget().offscreen_samples, 1_000_000);
    // A replacement must reuse the reservation even at the exact surface
    // limit. A second owner must still be rejected until the mount retires.
    for image in [WITHOUT_BLUR, GPU] {
        mounted
            .reload_module(
                &mut tree,
                &mut store,
                module(image, sandbox("mod.gpu", bounds)),
            )
            .unwrap();
        assert_eq!(mounted.gpu_admission_budget().offscreen_samples, 1_000_000);
    }
    let mut removals = tree.removal_cursor();
    let error = gpu_mount(
        &mut tree,
        &mut store,
        surface,
        "mod.other",
        "Isolated",
        bounds,
    )
    .unwrap_err();
    assert_eq!(
        ValidationIssue::from(error).kind(),
        &ValidationKind::GpuLimit(GpuAdmissionResource::OffscreenSamples)
    );
    assert_eq!(tree.drain_removals(&mut removals).unwrap().count(), 0);

    store.set_gpu_device_limits(limits).unwrap();
    let error = gpu_mount(
        &mut tree,
        &mut store,
        other_surface,
        "mod.other",
        "Isolated",
        bounds,
    )
    .unwrap_err();
    assert_eq!(
        ValidationIssue::from(error).kind(),
        &ValidationKind::GpuLimit(GpuAdmissionResource::OffscreenSamples)
    );
    mounted.unmount(&mut tree, &mut store);
    assert!(
        gpu_mount(
            &mut tree,
            &mut store,
            other_surface,
            "mod.other",
            "Isolated",
            bounds
        )
        .is_ok()
    );
}

#[test]
fn gpu_reservations_follow_the_staged_surface_only_when_admitted() {
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let [from, to, moving_surface] =
        [(); 3].map(|_| tree.spawn(NodeKind::Box, NodeStyle::default()));
    tree.append_child(from, moving_surface).unwrap();
    let bounds =
        GpuSurfaceBounds::new([100, 100], 1.0, NonZeroU32::MIN).expect("valid GPU surface bounds");
    let mut moving = gpu_mount(
        &mut tree,
        &mut store,
        moving_surface,
        "mod.moving",
        "Blur",
        bounds,
    )
    .unwrap();
    let mut resident =
        gpu_mount(&mut tree, &mut store, to, "mod.resident", "Blur", bounds).unwrap();
    let limits = SandboxPolicy::for_mount(MountId("mod.limits".into()))
        .limits
        .gpu
        .with(|options| {
            options.max_backdrop_blurs = 1;
            options.max_blur_radius = 6;
        });
    for surface in [from, to] {
        store
            .set_gpu_surface_limits(&tree, surface, limits)
            .unwrap();
    }
    store
        .set_gpu_device_limits(limits.with(|options| options.max_backdrop_blurs = 2))
        .unwrap();

    tree.append_child(to, moving_surface).unwrap();
    let revision = store.value_revision();
    let error = store.publish_frame(&mut tree, [&mut moving]).unwrap_err();
    assert!(error.message.contains("BackdropBlurs"), "{error}");
    assert_eq!(store.value_revision(), revision);
    let no_blur = limits.with(|options| options.max_backdrop_blurs = 0);
    let error = store
        .set_gpu_surface_limits(&tree, from, no_blur)
        .unwrap_err();
    assert_eq!(
        error.kind(),
        &ValidationKind::GpuLimit(GpuAdmissionResource::BackdropBlurs)
    );

    resident
        .reload_module(
            &mut tree,
            &mut store,
            module(WITHOUT_BLUR, sandbox("mod.resident", bounds)),
        )
        .unwrap();
    store
        .publish_frame(&mut tree, [&mut moving, &mut resident])
        .unwrap();
    assert_eq!(resident.gpu_admission_budget().backdrop_blurs, 0);
    store.set_gpu_surface_limits(&tree, from, no_blur).unwrap();
    let error = store
        .set_gpu_surface_limits(&tree, to, no_blur)
        .unwrap_err();
    assert_eq!(
        error.kind(),
        &ValidationKind::GpuLimit(GpuAdmissionResource::BackdropBlurs)
    );
    moving.unmount(&mut tree, &mut store);
    store.set_gpu_surface_limits(&tree, to, no_blur).unwrap();
}

#[test]
fn panicking_localizer_rolls_back_the_prepare_journal_and_preserves_the_input() {
    struct PanickingLocalizer;

    impl Localizer for PanickingLocalizer {
        fn revision(&self) -> u64 {
            panic!("localizer panic")
        }
        fn locale(&self) -> &str {
            "en"
        }
        fn direction(&self) -> fret_core::Direction {
            fret_core::Direction::Ltr
        }
        fn format(&self, _: &L10nRequest<'_>, _: &mut String) -> bool {
            false
        }
    }

    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let program = module(include_bytes!("fixtures/journal.fretb"), Default::default());
    let mut mount = program
        .mount(&mut tree, &mut store, "Main", Default::default())
        .unwrap();
    let button = mount.named_node("button").unwrap();
    let count = mount.public_global_path("count").unwrap();
    let occupant = tree.occupant_id(button).unwrap();
    assert!(tree.trigger(button, &EventKind::Click, ChangeSource::Mouse));
    let revision = store.value_revision();
    store.set_localizer(Some(Box::new(PanickingLocalizer)));

    assert!(
        catch_unwind(AssertUnwindSafe(
            || store.publish_frame(&mut tree, [&mut mount])
        ))
        .is_err()
    );
    assert_eq!(store.publication_stage(), None);
    assert_eq!(store.value_revision(), revision);
    assert_eq!(store.get(count), Some(&UiValue::I64(0)));
    assert!(occupant.is_live_in(&tree));

    store.set_localizer(None);
    store.publish_frame(&mut tree, [&mut mount]).unwrap();
    assert_eq!(store.get(count), Some(&UiValue::I64(1)));
    mount.unmount(&mut tree, &mut store);
    assert_eq!(store.get(count), None);
}

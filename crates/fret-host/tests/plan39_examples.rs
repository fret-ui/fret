#![cfg(not(target_arch = "wasm32"))]
#![forbid(unsafe_code)]

#[cfg(feature = "hot-reload")]
mod fs_staging {
    use std::{cell::RefCell, collections::BTreeMap, fs, io::Cursor, io::ErrorKind};

    use fret_data::{
        LiveOpsBudget, LiveOpsError, LiveOpsOverlay, LiveOpsPatchEntry, LiveOpsPatchManifest,
        LiveOpsReloadPlan,
        LiveOpsResourceClass::{Font, Texture, Theme},
        asset::AssetUri,
        runtime::MountedBundle,
    };
    use fret_host::hot_reload::{FsAssetError, FsAssetProvider, UnmappedPackagePolicy};

    #[test]
    fn fs_staging_feeds_a_generation_fenced_liveops_commit() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("workspace");
        let package = temp.path().join("package");
        fs::create_dir(&root).unwrap();
        fs::create_dir(&package).unwrap();
        fs::write(root.join("theme"), b"theme").unwrap();
        fs::write(package.join("panel.rgba"), b"rgba").unwrap();

        let mut assets = FsAssetProvider::new(&root).unwrap();
        assets.mount_package("@ops/hud", &package).unwrap();
        let theme = AssetUri::new("theme").unwrap();
        let texture = AssetUri::new("@ops/hud/panel.rgba").unwrap();
        let budget = LiveOpsBudget::default().with_max_total_bytes(9);
        let manifest = LiveOpsPatchManifest::new(
            5,
            [
                LiveOpsPatchEntry::from_payload(theme.clone(), Theme, b"theme"),
                LiveOpsPatchEntry::from_payload(texture.clone(), Texture, b"rgba"),
            ],
        )
        .unwrap()
        .with_expected_base_generation(4);
        let payloads = assets.stage_liveops_payloads(&manifest, &budget).unwrap();
        assert_eq!(payloads.get(&theme).unwrap().as_ref(), b"theme");
        assert_eq!(payloads.get(&texture).unwrap().as_ref(), b"rgba");

        let mut live = LiveOpsOverlay::new(4);
        let digest = manifest.manifest_digest();
        let prepared = live
            .prepare(manifest, |uri| payloads.get(uri).cloned(), &budget)
            .unwrap();
        let receipt = live.commit(prepared);
        assert_eq!(receipt.source_generation(), 4);
        assert_eq!(receipt.committed_generation(), 5);
        assert_eq!(receipt.manifest_digest(), digest);
        assert_eq!(receipt.changed_classes(), [Texture, Theme]);
        assert_eq!(receipt.applied_uris(), [texture.clone(), theme.clone()]);
        assert_eq!(receipt.failure(), None);
        assert_eq!(live.last_receipt(), Some(&receipt));
        assert_eq!(live.get(&theme).unwrap().as_ref(), b"theme");
        assert_eq!(live.get(&texture).unwrap().as_ref(), b"rgba");
    }

    #[test]
    fn fs_staging_rejects_unregistered_roots_schemes_and_oversized_files() {
        let root = tempfile::tempdir().unwrap();
        fs::create_dir_all(root.path().join("@ops/unmapped")).unwrap();
        fs::write(root.path().join("@ops/unmapped/theme"), b"theme").unwrap();
        fs::write(root.path().join("theme"), b"theme").unwrap();
        let assets = FsAssetProvider::with_wakeup_and_package_policy(
            root.path(),
            UnmappedPackagePolicy::WorkspaceFallback,
            || {},
        )
        .unwrap();
        let budget = LiveOpsBudget::default();
        for (name, bytes, kind) in [
            (
                "@ops/unmapped/theme",
                b"theme".as_slice(),
                ErrorKind::NotFound,
            ),
            (
                "https://ops/theme",
                b"theme".as_slice(),
                ErrorKind::InvalidInput,
            ),
            ("theme", b"tiny".as_slice(), ErrorKind::InvalidData),
        ] {
            let uri = AssetUri::new(name).unwrap();
            let manifest = LiveOpsPatchManifest::new(
                1,
                [LiveOpsPatchEntry::from_payload(uri.clone(), Theme, bytes)],
            )
            .unwrap();
            let error = assets
                .stage_liveops_payloads(&manifest, &budget)
                .unwrap_err();
            assert!(
                matches!(error, FsAssetError::LiveOpsPayload { uri: actual, source } if actual == uri && source.kind() == kind)
            );
        }

        let manifest = LiveOpsPatchManifest::new(
            1,
            [LiveOpsPatchEntry::from_payload(
                AssetUri::new("missing").unwrap(),
                Theme,
                b"theme",
            )],
        )
        .unwrap();
        assert!(matches!(
            assets.stage_liveops_payloads(&manifest, &budget.with_max_total_bytes(4)),
            Err(FsAssetError::LiveOpsBudget(
                LiveOpsError::TotalBytesExceeded { bytes: 5, limit: 4 }
            ))
        ));
    }

    #[cfg(any(unix, windows))]
    #[test]
    fn fs_staging_rejects_links_outside_the_mounted_package() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("workspace");
        let package = root.join("package");
        fs::create_dir_all(&package).unwrap();
        let outside = root.join("outside.theme");
        let link = package.join("linked.theme");
        fs::write(&outside, b"theme").unwrap();
        #[cfg(unix)]
        let linked = std::os::unix::fs::symlink(&outside, &link);
        #[cfg(windows)]
        let linked = std::os::windows::fs::symlink_file(&outside, &link);
        if let Err(error) = linked {
            if cfg!(windows)
                && (error.raw_os_error() == Some(1314)
                    || error.kind() == ErrorKind::PermissionDenied)
            {
                eprintln!(
                    "Skipping symlink assertion because this Windows account cannot create symlinks"
                );
                return;
            }
            panic!("could not create fixture symlink: {error}");
        }

        let mut assets = FsAssetProvider::new(&root).unwrap();
        assets.mount_package("@ops/hud", &package).unwrap();
        let uri = AssetUri::new("@ops/hud/linked.theme").unwrap();
        let manifest = LiveOpsPatchManifest::new(
            1,
            [LiveOpsPatchEntry::from_payload(
                uri.clone(),
                Theme,
                b"theme",
            )],
        )
        .unwrap();
        assert!(
            matches!(assets.stage_liveops_payloads(&manifest, &LiveOpsBudget::default()),
            Err(FsAssetError::LiveOpsPayload { uri: actual, source }) if actual == uri && source.kind() == ErrorKind::PermissionDenied)
        );
    }

    #[test]
    fn fs_staging_multi_class_transaction_rolls_back_atomically_on_invalid_png() {
        fn encode_rgba_png(rgba: [u8; 4]) -> Vec<u8> {
            let mut bytes = Vec::new();
            let mut encoder = png::Encoder::new(&mut bytes, 1, 1);
            encoder.set_color(png::ColorType::Rgba);
            encoder.set_depth(png::BitDepth::Eight);
            encoder
                .write_header()
                .unwrap()
                .write_image_data(&rgba)
                .unwrap();
            bytes
        }

        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let font_v1 = b"font-v1".as_slice();
        let texture_v1 = encode_rgba_png([12, 34, 56, 255]);
        let theme_v1 = b"theme-v1".as_slice();
        fs::write(root.join("a_hud.ttf"), font_v1).unwrap();
        fs::write(root.join("b_panel.png"), &texture_v1).unwrap();
        fs::write(root.join("c_theme.fret"), theme_v1).unwrap();

        let assets = FsAssetProvider::new(root).unwrap();
        let font_uri = AssetUri::new("a_hud.ttf").unwrap();
        let texture_uri = AssetUri::new("b_panel.png").unwrap();
        let theme_uri = AssetUri::new("c_theme.fret").unwrap();
        let budget = LiveOpsBudget::default();
        let mut live = LiveOpsOverlay::default();

        let initial_manifest = LiveOpsPatchManifest::new(
            1,
            [
                LiveOpsPatchEntry::from_payload(font_uri.clone(), Font, font_v1),
                LiveOpsPatchEntry::from_payload(texture_uri.clone(), Texture, &texture_v1),
                LiveOpsPatchEntry::from_payload(theme_uri.clone(), Theme, theme_v1),
            ],
        )
        .unwrap()
        .with_expected_base_generation(0);
        let staged = assets
            .stage_liveops_payloads(&initial_manifest, &budget)
            .unwrap();
        let prepared = live
            .prepare(initial_manifest, |uri| staged.get(uri).cloned(), &budget)
            .unwrap();
        let committed = live.commit(prepared);
        let plan = MountedBundle::liveops_reload_plan(&committed);
        assert_eq!(committed.failure(), None);
        assert_eq!(live.generation(), 1);
        assert!(plan.refresh_textures());
        assert!(plan.invalidate_font_metrics());
        assert!(plan.reload_theme());
        assert!(!plan.refresh_translations());

        // Stage a valid Font + invalid Texture PNG + valid Theme in a single batch.
        let font_v2 = b"font-v2".as_slice();
        let bad_png = b"not a valid PNG".as_slice();
        let theme_v2 = b"theme-v2".as_slice();
        fs::write(root.join("a_hud.ttf"), font_v2).unwrap();
        fs::write(root.join("b_panel.png"), bad_png).unwrap();
        fs::write(root.join("c_theme.fret"), theme_v2).unwrap();

        let bad_manifest = LiveOpsPatchManifest::new(
            2,
            [
                LiveOpsPatchEntry::from_payload(font_uri.clone(), Font, font_v2),
                LiveOpsPatchEntry::from_payload(texture_uri.clone(), Texture, bad_png),
                LiveOpsPatchEntry::from_payload(theme_uri.clone(), Theme, theme_v2),
            ],
        )
        .unwrap()
        .with_expected_base_generation(1);
        let staged = assets
            .stage_liveops_payloads(&bad_manifest, &budget)
            .unwrap();
        let prepared = live
            .prepare(bad_manifest, |uri| staged.get(uri).cloned(), &budget)
            .unwrap();

        let host = RefCell::new(BTreeMap::from([
            (font_uri.clone(), font_v1.to_vec()),
            (texture_uri.clone(), texture_v1.clone()),
            (theme_uri.clone(), theme_v1.to_vec()),
        ]));
        let mut reverted = Vec::new();
        let receipt = live.commit_with(
            prepared,
            |staged| {
                if staged.entry().class() == Texture {
                    png::Decoder::new(Cursor::new(staged.bytes().as_ref()))
                        .read_info()
                        .map_err(|error| error.to_string())?;
                }
                host.borrow_mut().insert(
                    staged.entry().uri().clone(),
                    staged.bytes().as_ref().to_vec(),
                );
                Ok(())
            },
            |uri, class, prior| {
                reverted.push((uri.clone(), class));
                if let Some(prior) = prior {
                    host.borrow_mut()
                        .insert(uri.clone(), prior.as_ref().to_vec());
                } else {
                    host.borrow_mut().remove(uri);
                }
                Ok(())
            },
        );
        assert!(receipt.rolled_back());
        assert_eq!(receipt.source_generation(), 1);
        assert_eq!(receipt.committed_generation(), 1);
        assert_eq!(receipt.applied_uris(), std::slice::from_ref(&font_uri));
        assert_eq!(reverted, [(font_uri.clone(), Font)]);
        assert!(receipt.rollback_failures().is_empty());
        assert!(!live.needs_recovery());
        assert!(matches!(
            receipt.failure(),
            Some(LiveOpsError::ApplyFailed {
                uri,
                class: Texture,
                ..
            }) if uri == &texture_uri
        ));
        assert_eq!(
            MountedBundle::liveops_reload_plan(&receipt),
            LiveOpsReloadPlan::default()
        );
        assert_eq!(live.generation(), 1);
        assert_eq!(live.get(&font_uri).unwrap().as_ref(), font_v1);
        assert_eq!(
            live.get(&texture_uri).unwrap().as_ref(),
            texture_v1.as_slice()
        );
        assert_eq!(live.get(&theme_uri).unwrap().as_ref(), theme_v1);
        assert_eq!(live.entry_class(&font_uri), Some(Font));
        assert_eq!(live.entry_class(&texture_uri), Some(Texture));
        assert_eq!(live.entry_class(&theme_uri), Some(Theme));
        assert_eq!(
            host.borrow().get(&font_uri).map(Vec::as_slice),
            Some(font_v1)
        );
        assert_eq!(
            host.borrow().get(&texture_uri).map(Vec::as_slice),
            Some(texture_v1.as_slice())
        );
        assert_eq!(
            host.borrow().get(&theme_uri).map(Vec::as_slice),
            Some(theme_v1)
        );
    }
}

#[cfg(feature = "backend-wgpu")]
mod renderer_telemetry {
    use fret_render::{
        BlendMode, Color, DrawCmd, DrawList, MaterialAdmissionError, MaterialAdmissionPolicy, Rect,
        UiSurface,
    };
    use fret_wgpu::{BackdropSource, PassTargetKey, WgpuUiRenderer};

    #[test]
    fn headless_hud_material_retains_the_pipeline_and_reports_finalized_frame_costs() {
        let mut options = wgpu::InstanceDescriptor::new_without_display_handle();
        options.backends = wgpu::Backends::NOOP;
        options.backend_options.noop = wgpu::NoopBackendOptions::enabled();
        let instance = wgpu::Instance::new(options);
        let adapter =
            pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default()))
                .unwrap();
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("fret.host.plan39_test_device"),
            ..Default::default()
        }))
        .unwrap();
        let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();

        const NAME: &str = "@hud/cooldown";
        const SOURCE: &str = include_str!("../../../examples/hud_glow.wgsl");
        let key = PassTargetKey::new(wgpu::TextureFormat::Rgba8UnormSrgb);
        let defaults = MaterialAdmissionPolicy::default();
        let policy = defaults.tighten(
            defaults
                .with_max_source_bytes(16 * 1024)
                .with_max_extra_bind_groups(0)
                .with_max_payload_bytes(20)
                .with_max_statement_complexity(256),
        );
        let (material, admitted) = renderer
            .admit_custom_material_wgsl(NAME, key, SOURCE, &[], &policy)
            .unwrap();
        assert!(admitted.admitted());
        assert_eq!(admitted.generation(), 1);
        let invalid = format!("@group(0) @binding(3) var<uniform> reserved: f32;\n{SOURCE}");
        let rejected = renderer
            .admit_custom_material_wgsl(NAME, key, &invalid, &[], &policy)
            .unwrap_err();
        assert_eq!(
            rejected.error(),
            Some(&MaterialAdmissionError::ForbiddenGroupZeroDeclaration { binding: 3 })
        );
        assert_eq!(
            rejected.retained_previous_generation(),
            Some(admitted.generation())
        );
        assert_eq!(renderer.material_id(NAME), Some(material));
        assert_eq!(
            renderer.material_generation(material),
            Some(admitted.generation())
        );
        assert_eq!(
            renderer.last_known_good_digest(material, key),
            Some(admitted.digest())
        );

        let mut list = DrawList::new();
        let root = Rect::new(0.0, 0.0, 48.0, 32.0);
        for color in [Color::BLACK, Color::WHITE] {
            list.push_quad(root, color, Default::default(), 1.0, Default::default());
        }
        let panel = Rect::new(4.0, 4.0, 24.0, 16.0);
        list.push(DrawCmd::PushLayer {
            bounds: panel,
            opacity: 0.75,
            blend_mode: BlendMode::SrcOver,
            color_matrix: None,
        });
        list.push_quad(
            panel,
            Color::WHITE,
            Default::default(),
            1.0,
            Default::default(),
        );
        list.push(DrawCmd::PopLayer);
        list.push_material(panel, material, &0.75_f32.to_le_bytes(), 1.0, 4);

        let size = [48_u32, 32];
        let surface = UiSurface::Offscreen {
            width: 48.0,
            height: 32.0,
            scale_factor: 1.0,
        };
        let mut pass = renderer.create_pass_state();
        renderer
            .prepare(&mut pass, &queue, &list, key, surface)
            .unwrap();
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("fret.host.plan39_test_frame"),
        });
        renderer
            .prepare_layers(
                &mut pass,
                &mut encoder,
                size,
                BackdropSource::Clear(wgpu::Color::TRANSPARENT),
            )
            .unwrap();
        queue.submit([encoder.finish()]);
        let stats = pass.last_stats();
        assert_eq!(stats.custom_materials, 1);
        assert_eq!(stats.viewport_pixels, 48 * 32);
        assert!(stats.estimated_shaded_pixels >= 2 * stats.viewport_pixels);
        assert!(stats.estimated_overdraw() >= 2.0);
        assert!(stats.pass_pixel_traffic > stats.viewport_pixels);
        assert!(stats.peak_offscreen_attachment_bytes > 0);
        assert_eq!(
            stats.peak_vram_estimate_bytes,
            stats.atlas_bytes + stats.peak_offscreen_attachment_bytes + stats.instance_upload_bytes
        );
    }
}

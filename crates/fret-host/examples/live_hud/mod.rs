mod acceptance;
mod gpu;
mod hud;
mod reload;
mod sources;
mod window;

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use fret_data::asset::{
    AssetBytes, AssetDirectory, AssetDiscovery, AssetProvider, AssetStatus, AssetUri, PackageRoots,
};
use fret_data::{LiveOpsOverlay, LiveOpsResourceClass, runtime::MountedBundle};
use fret_host::hot_reload::FsAssetProvider;

use gpu::{Gpu, ShaderChange};
use hud::{FONT_FILES, Hud, RESOURCE_DIR, SHADER, THEME};
use sources::{BlueprintSources, HudBlueprint};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

const THEMED_HUD: &str = "themed_hud.fret";

struct HudAssets<'a>(&'a mut dyn AssetProvider);

impl AssetProvider for HudAssets<'_> {
    fn package_roots(&self) -> &PackageRoots {
        self.0.package_roots()
    }

    fn supports_scheme(&self, scheme: &str) -> bool {
        self.0.supports_scheme(scheme)
    }

    fn discover(&mut self, directory: &AssetDirectory) -> AssetDiscovery {
        let embedded = if directory.as_str().is_empty() {
            AssetDiscovery::Entries(vec![THEMED_HUD.to_owned()])
        } else {
            AssetDiscovery::Absent
        };
        embedded.or_layer(|| self.0.discover(directory))
    }

    fn fetch(&mut self, uri: &str) -> AssetStatus {
        if uri == THEMED_HUD {
            return AssetStatus::Ready {
                bytes: AssetBytes::Static(include_bytes!("themed_hud.fret")),
                rev: 1,
            };
        }
        self.0.fetch(uri)
    }

    fn revision(&self, uri: &str) -> Option<u64> {
        if uri == THEMED_HUD {
            return Some(1);
        }
        self.0.revision(uri)
    }

    fn release(&mut self, uri: &AssetUri) {
        if uri.as_str() != THEMED_HUD {
            self.0.release(uri);
        }
    }
}

// Keep the example's gilrs source on default desktop builds. HostSession owns
// polling, focus, seat lifetime and routing once the backend is attached.
#[cfg(all(
    not(feature = "gamepad"),
    any(target_os = "macos", target_os = "windows")
))]
#[path = "../support/native_gamepad.rs"]
mod native_gamepad;

fn gamepad_backend() -> fret_host::gamepad::NativeGamepadBackend {
    #[cfg(all(
        not(feature = "gamepad"),
        any(target_os = "macos", target_os = "windows")
    ))]
    return std::mem::take(&mut *native_gamepad::NativeGamepadSource::new());
    #[cfg(any(
        feature = "gamepad",
        not(any(target_os = "macos", target_os = "windows"))
    ))]
    fret_host::gamepad::NativeGamepadBackend::new()
}

fn examples_dir() -> PathBuf {
    std::env::var_os("FRET_EXAMPLES_DIR").map_or_else(
        || Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples"),
        PathBuf::from,
    )
}

#[derive(Default)]
struct Changes {
    blueprint: bool,
    theme: bool,
    shader: bool,
    atlas: bool,
    fonts: bool,
}

impl Changes {
    const fn any(&self) -> bool {
        self.blueprint || self.theme || self.shader || self.atlas || self.fonts
    }
}

#[derive(Debug)]
struct Reload {
    elapsed: Duration,
    source_time: Duration,
    mount_time: Duration,
    shader: Option<ShaderChange>,
}

fn initial_blueprint(
    assets: &mut dyn AssetProvider,
    atlas: &AssetBytes,
) -> Result<(BlueprintSources, HudBlueprint)> {
    let mut sources = BlueprintSources::new(AssetUri::new(THEMED_HUD)?);
    let blueprint = sources
        .load(&mut HudAssets(assets), Some(atlas))?
        .ok_or("HUD source imports are pending")?;
    sources.commit(assets);
    Ok((sources, blueprint))
}

struct Live {
    hud: Box<Hud>,
    gpu: Gpu,
    worker: reload::Worker,
    liveops: LiveOpsOverlay,
}

/// CPU inputs are loaded before AppHost creates its first GPU context.
struct Initial {
    signal: reload::Signal,
    requests: std::sync::mpsc::Receiver<()>,
    assets: FsAssetProvider,
    sources: BlueprintSources,
    sprite: hud::PanelSprite,
    page: fret_data::atlas::AtlasPage,
    atlas_bytes: AssetBytes,
    shader: String,
    initial_entries: Vec<reload::LiveOpsEntryPayload>,
}

impl Initial {
    fn load(root: &Path) -> Result<(Box<Hud>, Box<Self>)> {
        let (signal, requests) = reload::Signal::new();
        let notifier = signal.clone();
        let mut assets = FsAssetProvider::with_atomic_save_wakeup(root, move || notifier.notify())?;
        let font_files = hud::read_fonts(&mut assets)?;
        let text = hud::build_fonts(&font_files)?;
        let (sprite, page) = hud::atlas(&mut assets)?;
        let atlas_bytes = hud::read_asset(&mut assets, page.image().as_str())?;
        let theme_bytes = hud::read_asset(&mut assets, THEME)?;
        let (sources, blueprint) = initial_blueprint(&mut assets, &atlas_bytes)?;
        let shader = Gpu::shader_source(&mut assets)?;
        let image = page.image().clone();
        let mut initial_entries = Vec::with_capacity(2 + font_files.len());
        initial_entries.push(reload::LiveOpsEntryPayload {
            uri: image,
            class: LiveOpsResourceClass::Texture,
            bytes: atlas_bytes.clone(),
        });
        initial_entries.push(reload::LiveOpsEntryPayload {
            uri: AssetUri::new(THEME)?,
            class: LiveOpsResourceClass::Theme,
            bytes: theme_bytes,
        });
        for (uri, bytes) in font_files {
            initial_entries.push(reload::LiveOpsEntryPayload {
                uri,
                class: LiveOpsResourceClass::Font,
                bytes,
            });
        }
        let hud = Box::new(Hud::new(
            blueprint,
            text,
            fret_render::MaterialId(0),
            sprite,
        )?);
        Ok((
            hud,
            Box::new(Self {
                signal,
                requests,
                assets,
                sources,
                sprite,
                page,
                atlas_bytes,
                shader,
                initial_entries,
            }),
        ))
    }

    fn publish(
        self,
        gpu: &mut gpu::GpuFrame<'_>,
        hud: &mut hud::HudState,
        liveops: &mut LiveOpsOverlay,
        wake: impl Fn() + Send + 'static,
    ) -> Result<reload::Worker> {
        let Self {
            signal,
            requests,
            assets,
            sources,
            sprite,
            page,
            atlas_bytes,
            shader,
            initial_entries,
        } = self;
        let shader = gpu.prepare_shader_source(shader, false)?;
        let view = Some(Gpu::decode_page(
            page,
            atlas_bytes.clone(),
            sprite.frame,
            gpu.device.limits().max_texture_dimension_2d,
        )?);
        gpu.with_page_transaction(|page_tx| {
            let mut ctx = (page_tx, view);
            let receipt = reload::publish_liveops_batch(
                liveops,
                initial_entries,
                &mut ctx,
                |(page_tx, view), staged| {
                    if staged.entry().class() == LiveOpsResourceClass::Texture {
                        let page = view.take().ok_or("HUD atlas was staged twice")?;
                        page_tx.stage(sprite.texture, page)?;
                    }
                    Ok(())
                },
                |(page_tx, _), _uri, class, _prior| {
                    if class == LiveOpsResourceClass::Texture {
                        page_tx.rollback();
                    }
                    Ok(())
                },
            )?;
            let plan = MountedBundle::liveops_reload_plan(&receipt);
            if plan.refresh_textures() {
                ctx.0.commit()?;
            }
            Ok(())
        })?;
        let (material, glow) = gpu.resources.install_shader(shader);
        hud.set_material(material, glow);
        let source = reload::Source {
            assets,
            sources,
            atlas_bytes,
            pending: Changes::default(),
            awaiting_pending: false,
            retry_pending: false,
            limit: gpu.device.limits().max_texture_dimension_2d,
        };
        reload::Worker::spawn(source, signal, requests, wake)
    }
}

impl Live {
    fn new(mut gpu: Gpu, root: &Path, wake: impl Fn() + Send + 'static) -> Result<Self> {
        let (mut hud, initial) = Initial::load(root)?;
        let mut liveops = LiveOpsOverlay::default();
        let worker = initial.publish(&mut gpu.frame(), &mut hud.state, &mut liveops, wake)?;
        Ok(Self {
            hud,
            gpu,
            worker,
            liveops,
        })
    }

    fn reload(&mut self) -> Result<Option<Reload>> {
        self.worker.publish(
            &mut self.hud.update(),
            &mut self.gpu.frame(),
            &mut self.liveops,
        )
    }
}

pub fn run() -> Result<()> {
    let mut args = std::env::args().skip(1);
    let root = examples_dir();
    match (args.next().as_deref(), args.next()) {
        (None, None) => window::run(root),
        (Some("--headless"), None) => acceptance::run(&root),
        (Some("--headless-input"), None) => acceptance::input_only(&root),
        _ => Err("usage: live_hud [--headless | --headless-input]".into()),
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use fret_data::asset::AssetBytes;

    use super::*;

    #[test]
    fn authored_hud_routes_gamepad_and_devtools_without_a_window() -> Result<()> {
        acceptance::input_only(&examples_dir())
    }

    #[derive(Default)]
    struct Sources {
        content: BTreeMap<&'static str, (&'static str, u64)>,
        revision: u64,
        released: Vec<AssetUri>,
    }

    impl Sources {
        fn set(&mut self, uri: &'static str, source: &'static str) {
            self.revision += 1;
            self.content.insert(uri, (source, self.revision));
        }
    }

    impl AssetProvider for Sources {
        fn discover(&mut self, directory: &AssetDirectory) -> AssetDiscovery {
            AssetDiscovery::Absent.with_entries(self.content.keys().filter_map(|uri| {
                let uri = AssetUri::new(uri).ok()?;
                directory.child_containing(&uri).map(str::to_owned)
            }))
        }

        fn fetch(&mut self, uri: &str) -> AssetStatus {
            self.content
                .get(uri)
                .map_or(AssetStatus::NotFound, |&(source, rev)| AssetStatus::Ready {
                    bytes: AssetBytes::Static(source.as_bytes()),
                    rev,
                })
        }

        fn revision(&self, _: &str) -> Option<u64> {
            None
        }

        fn release(&mut self, uri: &AssetUri) {
            self.released.push(uri.clone());
        }
    }

    #[test]
    fn keeps_mounted_sources_through_pending_and_rejected_reload_attempts() {
        let root = AssetUri::new("hud.fret").unwrap();
        let old = AssetUri::new("old.fret").unwrap();
        let abandoned = AssetUri::new("abandoned.fret").unwrap();
        let replacement = AssetUri::new("lib/current.fret").unwrap();
        let leaf = AssetUri::new("lib/nested.fret").unwrap();
        let mut assets = Sources::default();
        for (uri, source) in [
            (
                "hud.fret",
                r#"@fret(1)
import "./old.fret" as one
import "./old.fret" as two

export component PlayerHud() { text(f"{one::size} {two::size}") }"#,
            ),
            (
                "old.fret",
                r#"@fret(1)
export const size: Int = 5"#,
            ),
        ] {
            assets.set(uri, source);
        }
        let mut sources = BlueprintSources::new(root);
        assert!(sources.load(&mut assets, None).unwrap().is_some());
        sources.commit(&mut assets);

        assets.set(
            "hud.fret",
            r#"@fret(1)
import { HudPanel } from "./abandoned.fret"

export component PlayerHud() { HudPanel() }"#,
        );
        assert!(sources.load(&mut assets, None).unwrap().is_none());
        assert!(sources.contains(&abandoned));
        assert!(sources.contains(&old));
        assert!(assets.released.is_empty());

        assets.set(
            "hud.fret",
            r#"@fret(1)
import { HudPanel } from "./lib/current.fret"

export component PlayerHud() { HudPanel() }"#,
        );
        assets.set("lib/current.fret", "@fret(1)\nexport component Broken() {");
        assert!(sources.load(&mut assets, None).is_err());
        assert!(sources.contains(&replacement));
        assert!(!sources.contains(&abandoned));
        assert!(sources.contains(&old));
        assert_eq!(assets.released, std::slice::from_ref(&abandoned));

        assets.set(
            "lib/current.fret",
            r#"@fret(1)
export import { HudPanel } from "./nested.fret""#,
        );
        assert!(sources.load(&mut assets, None).unwrap().is_none());
        assert!(sources.contains(&replacement));
        assert!(sources.contains(&leaf));
        assert!(sources.contains(&old));

        assets.set(
            "lib/nested.fret",
            r#"@fret(1)
export component HudPanel() { frame }"#,
        );
        assert!(sources.load(&mut assets, None).unwrap().is_some());
        assert_eq!(assets.released, std::slice::from_ref(&abandoned));
        sources.commit(&mut assets);
        assert!(!sources.contains(&old));
        assert!(sources.contains(&leaf));
        assert_eq!(assets.released, [abandoned, old]);
    }
}

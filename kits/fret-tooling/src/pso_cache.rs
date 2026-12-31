//! Hostless cache for canonical source packages. The host authenticates the
//! package digest and protects storage against substitution of valid images.
//! Mounting still performs semantic, asset and cumulative quota admission.

use std::{borrow::Cow, cell::RefCell, collections::HashMap, io};

pub use fret_compiler::MemoryPackageFs;
use fret_compiler::{CompileOptions, CompilerDiagnostic, PackageFs, compile_package};
use fret_data::runtime::envelope as loader;
pub use loader::{BundleRole, LoadError, MountProfile};

/// Source of the verified bundle returned by a cache lookup.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PsoCacheOutcome {
    /// Accepted the package’s supplied compiled image.
    PrebuiltHit,
    /// Reused a compatible image from host storage.
    DiskCacheHit,
    /// Compiled a fresh image from package sources.
    Recompiled,
}

/// Failure obtaining a compatible compiled package image.
#[derive(Debug, thiserror::Error)]
pub enum PsoCacheError {
    /// Bundle verification or admission failed.
    #[error(transparent)]
    Load(#[from] LoadError),
    /// Source compilation produced diagnostics and no bundle.
    #[error("source compilation produced no bundle")]
    Compile(Vec<CompilerDiagnostic>),
    /// The host cache store reported an I/O failure.
    #[error(transparent)]
    Io(#[from] io::Error),
}

/// One source package compiled for a specific ABI, target and policy.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct PsoCacheKey {
    pak_content_hash: [u8; 16],
    abi_fingerprint: [u8; 16],
    role: BundleRole,
    expected_binding_hash: [u8; 16],
    compile_profile_digest: [u8; 16],
}

impl PsoCacheKey {
    /// Builds a `.fretb` filename scoped to content, ABI, bindings and policy.
    pub fn file_name(&self) -> String {
        let Self {
            pak_content_hash,
            abi_fingerprint,
            role,
            expected_binding_hash,
            compile_profile_digest,
        } = *self;
        let mut scope = [0; 33];
        scope[0] = role as u8;
        scope[1..17].copy_from_slice(&expected_binding_hash);
        scope[17..].copy_from_slice(&compile_profile_digest);
        let scope = loader::blake3_128_domain(b"fret-pso-scope-1", &scope, &[]);
        let hex = u128::from_be_bytes;
        format!(
            "{:032x}-{:032x}-{:032x}.fretb",
            hex(pak_content_hash),
            hex(abi_fingerprint),
            hex(scope)
        )
    }
}

/// Storage supplied by the host. Only missing entries return `Ok(None)`.
pub trait PsoCacheStore {
    /// Return at most `max_bytes + 1` bytes to detect overlong images.
    fn read_bounded(&self, key: &PsoCacheKey, max_bytes: u32) -> io::Result<Option<Vec<u8>>>;
    /// Publish a complete verified image or leave the previous entry intact.
    fn write_atomic(&self, key: &PsoCacheKey, bytes: &[u8]) -> io::Result<()>;
}

/// Process-local store for compiled package images.
#[derive(Debug, Default)]
pub struct MemoryPsoCacheStore {
    images: RefCell<HashMap<PsoCacheKey, Vec<u8>>>,
}

impl PsoCacheStore for MemoryPsoCacheStore {
    fn read_bounded(&self, key: &PsoCacheKey, max_bytes: u32) -> io::Result<Option<Vec<u8>>> {
        let limit = (max_bytes as usize).saturating_add(1);
        Ok(self
            .images
            .borrow()
            .get(key)
            .map(|image| image[..limit.min(image.len())].to_vec()))
    }

    fn write_atomic(&self, key: &PsoCacheKey, bytes: &[u8]) -> io::Result<()> {
        self.images.borrow_mut().insert(*key, bytes.to_vec());
        Ok(())
    }
}

/// Host-backed cache scoped to one role, binding hash and mount policy.
pub struct PsoCache<'s> {
    store: &'s dyn PsoCacheStore,
    role: BundleRole,
    expected_binding_hash: [u8; 16],
    profile: MountProfile,
}

impl std::fmt::Debug for PsoCache<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PsoCache")
            .field("role", &self.role)
            .field("expected_binding_hash", &self.expected_binding_hash)
            .field("profile", &self.profile)
            .finish_non_exhaustive()
    }
}

impl<'s> PsoCache<'s> {
    /// Binds a storage provider to the expected package compatibility constraints.
    pub fn new(
        store: &'s dyn PsoCacheStore,
        role: BundleRole,
        expected_binding_hash: [u8; 16],
        profile: MountProfile,
    ) -> Self {
        Self {
            store,
            role,
            expected_binding_hash,
            profile,
        }
    }

    /// Combines the package digest with the current ABI and compilation profile.
    pub fn key(&self, pak_content_hash: [u8; 16]) -> PsoCacheKey {
        PsoCacheKey {
            pak_content_hash,
            abi_fingerprint: loader::current_abi_fingerprint(),
            role: self.role,
            expected_binding_hash: self.expected_binding_hash,
            compile_profile_digest: self.profile.compile_profile_digest(),
        }
    }

    /// Try the shipped image, then storage, then compile the canonical `fret.toml`
    /// and `.fret` files. The host's digest must cover the selected package and
    /// all compile inputs, including workspace dependencies and the target App.
    /// A hit never reads sources. The compiler only emits unsigned images, so a
    /// signature-required profile needs an already signed, compatible image.
    pub fn load<'a>(
        &self,
        pak_content_hash: [u8; 16],
        fs: &dyn PackageFs,
        package_root: &str,
        prebuilt: Option<&'a [u8]>,
        verify_ed25519: impl Fn(&[u8; loader::FRETB_ED25519_MSG_LEN], &[u8; 64]) -> bool,
    ) -> Result<(PsoCacheOutcome, Cow<'a, [u8]>), PsoCacheError> {
        self.resolve(pak_content_hash, prebuilt, verify_ed25519, || {
            let options = CompileOptions::default()
                .with_mount_profile(self.profile)
                .with_pack_mod(false);
            let output = compile_package(fs, package_root, None, &options);
            output
                .fretb
                .ok_or(PsoCacheError::Compile(output.diagnostics))
        })
    }

    fn resolve<'a>(
        &self,
        pak_content_hash: [u8; 16],
        prebuilt: Option<&'a [u8]>,
        verify_ed25519: impl Fn(&[u8; loader::FRETB_ED25519_MSG_LEN], &[u8; 64]) -> bool,
        compile: impl FnOnce() -> Result<Vec<u8>, PsoCacheError>,
    ) -> Result<(PsoCacheOutcome, Cow<'a, [u8]>), PsoCacheError> {
        let verify = |bytes: &[u8]| {
            loader::verify_fretb_envelope_for_role(
                bytes,
                Some(self.role),
                Some(self.expected_binding_hash),
                &self.profile,
                loader::blake3_128_domain,
                &verify_ed25519,
            )
            .map(|_| ())
        };
        if let Some(bytes) = prebuilt {
            match verify(bytes) {
                Ok(()) => return Ok((PsoCacheOutcome::PrebuiltHit, Cow::Borrowed(bytes))),
                Err(LoadError::IncompatibleAbiFingerprint) => {}
                Err(error) => return Err(error.into()),
            }
        }
        let key = self.key(pak_content_hash);
        let limit = match self.role {
            BundleRole::App => self.profile.max_app_bundle_bytes,
            BundleRole::Mod => self.profile.max_mod_bundle_bytes,
        };
        if let Some(bytes) = self.store.read_bounded(&key, limit)? {
            match verify(&bytes) {
                Ok(()) => return Ok((PsoCacheOutcome::DiskCacheHit, Cow::Owned(bytes))),
                Err(LoadError::IncompatibleAbiFingerprint | LoadError::InvalidHeaderOrDigest) => {}
                Err(error) => return Err(error.into()),
            }
        }
        if self.profile.require_ed25519_signature {
            return Err(LoadError::SignatureRequiredOrInvalid.into());
        }
        let bytes = compile()?;
        verify(&bytes)?;
        self.store.write_atomic(&key, &bytes)?;
        Ok((PsoCacheOutcome::Recompiled, Cow::Owned(bytes)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fret_compiler::DOMAIN_PKGID;
    use loader::{
        DOMAIN_CONTENT, FRETB_ABI_FINGERPRINT_OFFSET, FRETB_DIGEST_OFFSET, FRETB_HEADER_LEN,
        blake3_128_domain,
    };
    use std::cell::Cell;

    const PAK: [u8; 16] = [0xab; 16];

    struct Fixture {
        store: MemoryPsoCacheStore,
        sources: MemoryPackageFs,
        prebuilt: Vec<u8>,
    }

    impl Fixture {
        fn new() -> Self {
            let mut sources = MemoryPackageFs::new();
            sources.insert_text("fret.toml", "[workspace]\nmembers = ['app', 'patch']\n");
            sources.insert_text(
                "app/fret.toml",
                "[package]\nname = 'app'\nversion = '1.0.0'\nrole = 'app'\nentry = 'main.fret'\n",
            );
            sources.insert_text(
                "app/main.fret",
                "@fret(1)\nexport component Host() { row as export part card: Skin<Paint> }\n",
            );
            sources.insert_text("patch/fret.toml", "[package]\nname = 'patch'\nversion = '1.0.0'\nrole = 'mod'\nentry = 'main.fret'\n[mod]\ntarget = 'app'\ntarget_version = '>=1.0, <2.0'\n");
            sources.insert_text(
                "patch/main.fret",
                "@fret(1)\n@mod override Host { part card { bg: #fff } }\n",
            );
            let output = compile_package(&sources, "patch", None, &CompileOptions::default());
            let prebuilt = output
                .fretb
                .unwrap_or_else(|| panic!("{:?}", output.diagnostics));
            Self {
                store: MemoryPsoCacheStore::default(),
                sources,
                prebuilt,
            }
        }

        fn cache(&self) -> PsoCache<'_> {
            let binding = blake3_128_domain(DOMAIN_PKGID, b"app", &[]);
            PsoCache::new(
                &self.store,
                BundleRole::Mod,
                binding,
                MountProfile::default(),
            )
        }

        fn stale_image(&self) -> Vec<u8> {
            let cache = self.cache();
            let mut stale = self.prebuilt.clone();
            stale[FRETB_ABI_FINGERPRINT_OFFSET] ^= 1;
            reseal(&mut stale);
            assert_eq!(
                loader::verify_fretb_envelope(
                    &stale,
                    Some(cache.expected_binding_hash),
                    &cache.profile,
                    blake3_128_domain,
                    |_, _| false,
                )
                .unwrap_err(),
                LoadError::IncompatibleAbiFingerprint
            );
            stale
        }
    }

    impl PsoCache<'_> {
        fn put(&self, bytes: &[u8]) {
            self.store.write_atomic(&self.key(PAK), bytes).unwrap();
        }
        fn get(&self) -> Option<Vec<u8>> {
            self.store.read_bounded(&self.key(PAK), u32::MAX).unwrap()
        }
    }

    fn reseal(bytes: &mut [u8]) {
        let digest = blake3_128_domain(
            DOMAIN_CONTENT,
            &bytes[..FRETB_DIGEST_OFFSET],
            &bytes[FRETB_HEADER_LEN..],
        );
        bytes[FRETB_DIGEST_OFFSET..FRETB_HEADER_LEN].copy_from_slice(&digest);
    }

    #[test]
    fn prebuilt_precedes_disk_and_never_compiles() {
        let fixture = Fixture::new();
        let cache = fixture.cache();
        cache.put(b"broken");
        let (outcome, bytes) = cache
            .resolve(
                PAK,
                Some(&fixture.prebuilt),
                |_, _| false,
                || panic!("unexpected compiler call"),
            )
            .unwrap();
        assert_eq!(outcome, PsoCacheOutcome::PrebuiltHit);
        assert!(matches!(bytes, Cow::Borrowed(_)));
        assert_eq!(bytes.as_ref(), fixture.prebuilt);
        assert_eq!(cache.get().unwrap(), b"broken");
    }

    #[test]
    fn stale_prebuilt_compiles_once_then_uses_verified_disk_image() {
        let fixture = Fixture::new();
        let cache = fixture.cache();
        let stale = fixture.stale_image();
        let count = Cell::new(0);
        let load = || {
            cache
                .resolve(
                    PAK,
                    Some(&stale),
                    |_, _| false,
                    || {
                        count.set(count.get() + 1);
                        Ok(compile_package(
                            &fixture.sources,
                            "patch",
                            None,
                            &CompileOptions::default(),
                        )
                        .fretb
                        .unwrap())
                    },
                )
                .unwrap()
        };
        let (first, bytes) = load();
        assert_eq!(first, PsoCacheOutcome::Recompiled);
        assert_eq!(bytes.as_ref(), fixture.prebuilt);
        assert_eq!(count.get(), 1);
        assert_eq!(cache.get().unwrap(), fixture.prebuilt);
        let fp = u128::from_be_bytes(loader::current_abi_fingerprint());
        let name = cache.key(PAK).file_name();
        assert!(name.starts_with(&format!("{}-{fp:032x}-", "ab".repeat(16))));
        assert_eq!(name.strip_suffix(".fretb").unwrap().len(), 3 * 32 + 2);
        assert_eq!(load(), (PsoCacheOutcome::DiskCacheHit, bytes));
        assert_eq!(count.get(), 1);
    }

    #[test]
    fn stale_wrong_role_prebuilt_never_compiles() {
        let fixture = Fixture::new();
        let mut cache = fixture.cache();
        // Keep the Mod's binding valid to isolate role admission from target checks.
        cache.role = BundleRole::App;
        assert_role_rejected(&cache, Some(&fixture.stale_image()));
    }

    #[test]
    fn stale_wrong_role_disk_entry_never_compiles() {
        let fixture = Fixture::new();
        let mut cache = fixture.cache();
        cache.role = BundleRole::App;
        cache.put(&fixture.stale_image());
        assert_role_rejected(&cache, None);
    }

    fn assert_role_rejected(cache: &PsoCache<'_>, prebuilt: Option<&[u8]>) {
        let before = cache.get();
        let result = cache.resolve(
            PAK,
            prebuilt,
            |_, _| false,
            || panic!("unexpected compiler call"),
        );
        assert!(matches!(
            result,
            Err(PsoCacheError::Load(LoadError::ModForbiddenBinarySection))
        ));
        assert_eq!(cache.get(), before);
    }

    #[test]
    fn truncated_and_tampered_disk_entries_are_replaced() {
        let fixture = Fixture::new();
        let cache = fixture.cache();
        let mut corrupt = fixture.prebuilt.clone();
        corrupt[FRETB_DIGEST_OFFSET] ^= 1;
        for broken in [b"truncated".as_slice(), &corrupt] {
            cache.put(broken);
            let (outcome, bytes) = cache
                .load(PAK, &fixture.sources, "patch", None, |_, _| false)
                .unwrap();
            assert_eq!(outcome, PsoCacheOutcome::Recompiled);
            assert_eq!(bytes.as_ref(), fixture.prebuilt);
            assert_eq!(cache.get().unwrap(), fixture.prebuilt);
        }
    }

    #[test]
    fn failed_rebuild_preserves_entry() {
        let fixture = Fixture::new();
        let cache = fixture.cache();
        cache.put(b"truncated");
        let missing = MemoryPackageFs::new();
        assert!(matches!(
            cache.load(PAK, &missing, "patch", None, |_, _| false),
            Err(PsoCacheError::Compile(errors)) if !errors.is_empty()
        ));
        assert_eq!(cache.get().unwrap(), b"truncated");
    }

    #[test]
    fn shared_store_isolates_roles_bindings_and_compilation_profiles() {
        let fixture = Fixture::new();
        let original = fixture.cache();
        let mut role = fixture.cache();
        role.role = BundleRole::App;
        let mut binding = fixture.cache();
        binding.expected_binding_hash[0] ^= 1;
        let mut blur = fixture.cache();
        blur.profile.max_mod_blur_radius_dp = 7.5;
        let mut structural = fixture.cache();
        structural.profile.admission_limits.max_state_scopes -= 1;
        let mut signature = fixture.cache();
        signature.profile.require_ed25519_signature = true;
        let configs = [original, role, binding, blur, structural, signature];
        let mut names = std::collections::HashSet::new();
        for (index, cache) in configs.iter().enumerate() {
            assert!(names.insert(cache.key(PAK).file_name()));
            assert!(cache.get().is_none());
            cache.put(&[index as u8; 10]);
        }
        for (index, cache) in configs.iter().enumerate() {
            assert_eq!(cache.get().unwrap(), [index as u8; 10]);
            assert_eq!(
                fixture
                    .store
                    .read_bounded(&cache.key(PAK), 3)
                    .unwrap()
                    .unwrap(),
                [index as u8; 4]
            );
        }
    }

    #[test]
    fn binding_is_mandatory_on_all_three_paths() {
        let fixture = Fixture::new();
        let mut cache = fixture.cache();
        cache.expected_binding_hash[0] ^= 1;
        let check = |prebuilt| {
            assert!(matches!(
                cache.load(PAK, &fixture.sources, "patch", prebuilt, |_, _| false),
                Err(PsoCacheError::Load(LoadError::BindingOrVersionMismatch))
            ))
        };
        check(Some(&fixture.prebuilt));
        check(None);
        assert!(cache.get().is_none());
        cache.put(&fixture.prebuilt);
        check(None);
    }

    #[test]
    fn policy_failures_never_fall_back_to_unsigned_source() {
        let fixture = Fixture::new();
        let mut cache = fixture.cache();
        let mut forbidden = fixture.prebuilt.clone();
        // Replace ModOverrides with an App-only table, keeping directory order.
        let count = u16::from_le_bytes([forbidden[10], forbidden[11]]) as usize;
        let last = FRETB_HEADER_LEN + (count - 1) * 16;
        forbidden[last] = fret_data::blueprint::SectionKind::ControllerWireTable as u8;
        reseal(&mut forbidden);
        let mut signed = fixture.prebuilt.clone();
        signed[9] |= 1;
        reseal(&mut signed);
        signed.extend([7; 64]);
        for (bytes, error) in [
            (&forbidden, LoadError::ModForbiddenBinarySection),
            (&signed, LoadError::SignatureRequiredOrInvalid),
        ] {
            let reject = |image| {
                cache
                    .resolve(PAK, image, |_, _| false, || panic!("policy bypass"))
                    .unwrap_err()
            };
            assert!(matches!(reject(Some(bytes)),PsoCacheError::Load(e) if e == error));
            cache.put(bytes);
            assert!(matches!(reject(None),PsoCacheError::Load(e) if e == error));
            assert_eq!(cache.get().unwrap(), *bytes);
        }
        cache.profile.require_ed25519_signature = true;
        cache.put(&signed);
        let (outcome, _) = cache
            .load(
                PAK,
                &fixture.sources,
                "patch",
                None,
                |message, signature| {
                    message[16..] == signed[..FRETB_HEADER_LEN] && signature == &[7; 64]
                },
            )
            .unwrap();
        assert_eq!(outcome, PsoCacheOutcome::DiskCacheHit);
        assert!(matches!(
            cache.load([0; 16], &fixture.sources, "patch", None, |_, _| false),
            Err(PsoCacheError::Load(LoadError::SignatureRequiredOrInvalid))
        ));
    }
}

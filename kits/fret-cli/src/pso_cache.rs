//! Desktop storage for the hostless package cache.
use fret_tooling::pso_cache::{PsoCacheKey, PsoCacheStore};
use std::{
    fs::{self, File},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

/// The host must keep this directory private to trusted cache writers.
#[derive(Debug, Clone)]
pub struct DiskPsoCacheStore {
    directory: PathBuf,
}

impl DiskPsoCacheStore {
    /// Selects a trusted cache directory, creating it on the first write if needed.
    pub fn new(directory: impl Into<PathBuf>) -> Self {
        Self {
            directory: directory.into(),
        }
    }
}

impl PsoCacheStore for DiskPsoCacheStore {
    fn read_bounded(&self, key: &PsoCacheKey, max_bytes: u32) -> io::Result<Option<Vec<u8>>> {
        let file = match File::open(self.directory.join(key.file_name())) {
            Ok(file) => file,
            Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(err) => return Err(err),
        };
        let mut bytes = Vec::new();
        file.take(u64::from(max_bytes) + 1)
            .read_to_end(&mut bytes)?;
        Ok(Some(bytes))
    }

    fn write_atomic(&self, key: &PsoCacheKey, bytes: &[u8]) -> io::Result<()> {
        fs::create_dir_all(&self.directory)?;
        publish(&self.directory.join(key.file_name()), bytes)
    }
}

// Create exclusively beside the final file. A failed writer never unlinks an
// existing cache entry or a concurrent writer's temporary file.
fn publish(path: &Path, bytes: &[u8]) -> io::Result<()> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    loop {
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let tmp = path.with_extension(format!("{}.{id}.tmp", std::process::id()));
        let mut file = match File::create_new(&tmp) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        };
        let written = file.write_all(bytes).and_then(|()| file.sync_all());
        drop(file);
        let result = written.and_then(|()| fs::rename(&tmp, path));
        if result.is_err() {
            let _ = fs::remove_file(tmp);
        }
        return result;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fret_data::runtime::envelope::{DOMAIN_PKGID, FRETB_DIGEST_OFFSET, blake3_128_domain};
    use fret_tooling::pso_cache::{
        BundleRole, MemoryPackageFs, MountProfile, PsoCache, PsoCacheOutcome,
    };

    const PAK: [u8; 16] = [0xcd; 16];

    fn cache(store: &DiskPsoCacheStore, profile: MountProfile) -> PsoCache<'_> {
        PsoCache::new(
            store,
            BundleRole::Mod,
            blake3_128_domain(DOMAIN_PKGID, b"app", &[]),
            profile,
        )
    }

    fn sources() -> MemoryPackageFs {
        let mut fs = MemoryPackageFs::new();
        fs.insert_text("fret.toml", "[workspace]\nmembers = ['app', 'patch']\n");
        fs.insert_text(
            "app/fret.toml",
            "[package]\nname = 'app'\nversion = '1.0.0'\nrole = 'app'\nentry = 'main.fret'\n",
        );
        fs.insert_text(
            "app/main.fret",
            "@fret(1)\nexport component Host() { row as export part card: Skin<Paint> }\n",
        );
        fs.insert_text("patch/fret.toml", "[package]\nname = 'patch'\nversion = '1.0.0'\nrole = 'mod'\nentry = 'main.fret'\n[mod]\ntarget = 'app'\ntarget_version = '>=1.0, <2.0'\n");
        fs.insert_text(
            "patch/main.fret",
            "@fret(1)\n@mod override Host { part card { bg: #fff } }\n",
        );
        fs
    }

    #[test]
    fn failed_rename_cleans_up_only_the_temporary_file() {
        let dir = tempfile::tempdir().unwrap();
        let store = DiskPsoCacheStore::new(dir.path());
        let key = cache(&store, MountProfile::default()).key(PAK);
        let occupied = dir.path().join(key.file_name());
        fs::create_dir(&occupied).unwrap();
        assert!(store.write_atomic(&key, b"image").is_err());
        assert!(occupied.is_dir());
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[test]
    fn reads_are_bounded_and_corrupt_images_are_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let store = DiskPsoCacheStore::new(dir.path().join("cache"));
        let cache = cache(&store, MountProfile::default());
        let key = cache.key(PAK);
        let sources = sources();
        let load = || {
            cache
                .load(PAK, &sources, "patch", None, |_, _| false)
                .unwrap()
        };
        assert!(store.read_bounded(&key, 2).unwrap().is_none());
        store.write_atomic(&key, b"truncated").unwrap();
        assert_eq!(store.read_bounded(&key, 2).unwrap().unwrap(), b"tru");
        let (first, bytes) = load();
        assert_eq!(first, PsoCacheOutcome::Recompiled);
        let mut corrupt = bytes.to_vec();
        corrupt[FRETB_DIGEST_OFFSET] ^= 1;
        store.write_atomic(&key, &corrupt).unwrap();
        assert_eq!(load(), (PsoCacheOutcome::Recompiled, bytes.clone()));
        assert_eq!(load(), (PsoCacheOutcome::DiskCacheHit, bytes));
        assert_eq!(fs::read_dir(&store.directory).unwrap().count(), 1);
    }

    #[test]
    fn two_profiles_share_a_directory_without_reusing_each_others_images() {
        let dir = tempfile::tempdir().unwrap();
        let store = DiskPsoCacheStore::new(dir.path());
        let profile = MountProfile::default();
        let caches = [
            cache(&store, profile),
            cache(&store, profile.with(|p| p.max_mod_blur_radius_dp = 4.0)),
        ];
        let sources = sources();
        for expected in [PsoCacheOutcome::Recompiled, PsoCacheOutcome::DiskCacheHit] {
            for cache in &caches {
                let (outcome, _) = cache
                    .load(PAK, &sources, "patch", None, |_, _| false)
                    .unwrap();
                assert_eq!(outcome, expected);
                assert!(dir.path().join(cache.key(PAK).file_name()).is_file());
            }
        }
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 2);
    }
}

//! Canonical lexical identities for retained sites and their owning frames.
use super::{
    BundleError, FretBundle, MountedBundle, MountedImage, Retained, reload::ReconcileMode, rom,
    rom::Owner,
};
use fret_loader::{Blake3Hasher, blake3_64};

// The coordinates already live on Retained. Scoped commit rebases instance,
// and a keyed swap replaces the frame in place. Never retain a reference into
// a prior image or a row-relative slot here.
#[derive(Debug, Clone, Copy)]
pub(super) enum NodeIdentity {
    // Byte alignment keeps the tag and payload at 17 bytes, without
    // spending an extra aligned word per retained node or reserving a hash.
    Canonical([u8; 8], [u8; 8]),
    Display,
}

#[cfg(test)]
thread_local! {
    pub(super) static NODE_HASHES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    pub(super) static FRAME_HASHES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    pub(super) static TEXT_HASHES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

impl From<SiteIdentity> for NodeIdentity {
    fn from(id: SiteIdentity) -> Self {
        Self::Canonical(id.reload.to_ne_bytes(), id.streaming.to_ne_bytes())
    }
}

impl Retained {
    pub(super) fn is_display_site(&self) -> bool {
        matches!(self.identity, NodeIdentity::Display)
    }

    pub(super) fn eager_identity(&self) -> Option<SiteIdentity> {
        match self.identity {
            NodeIdentity::Display => None,
            NodeIdentity::Canonical(reload, streaming) => Some(SiteIdentity {
                reload: u64::from_ne_bytes(reload),
                streaming: u64::from_ne_bytes(streaming),
            }),
        }
    }

    fn frame_site<'a>(&self, image: &'a MountedImage) -> (SiteIdentity, &'a rom::Record) {
        let frame = &image.instances[self.instance];
        (
            frame.identity,
            &image.rom.owners[&frame.owner].records[self.record as usize],
        )
    }

    // Projection can introduce another scope beyond the lexical frame.
    // Only sites with the unmodified frame prefix may be replayed directly.
    pub(super) fn is_frame_site(&self, image: &MountedImage) -> bool {
        self.eager_identity().is_none_or(|id| {
            let (frame, site) = self.frame_site(image);
            canonical(&image.program, frame, site) == id
        })
    }

    pub(super) fn identity(&self, image: &MountedImage) -> SiteIdentity {
        self.eager_identity().unwrap_or_else(|| {
            let (frame, site) = self.frame_site(image);
            canonical(&image.program, frame, site)
        })
    }

    pub(super) fn identity_key(&self, image: &MountedImage, mode: ReconcileMode) -> u64 {
        if let Some(id) = self.eager_identity() {
            return id.key(mode);
        }
        let (frame, site) = self.frame_site(image);
        site_key(&image.program, frame, site, mode)
    }

    pub(super) fn reload_identity(&self, image: &MountedImage) -> u64 {
        self.identity_key(image, ReconcileMode::Reload)
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct SiteIdentity {
    pub(super) reload: u64,
    pub(super) streaming: u64,
}

impl SiteIdentity {
    pub(super) fn scoped(self, scope: Self) -> Self {
        Self {
            reload: scoped_identity(self.reload, scope.reload),
            streaming: scoped_identity(self.streaming, scope.streaming),
        }
    }

    pub(super) fn key(self, mode: ReconcileMode) -> u64 {
        match mode {
            ReconcileMode::Update | ReconcileMode::Reload => self.reload,
            ReconcileMode::Streaming => self.streaming,
        }
    }
}

// The parent is the first eight bytes, so no compressed prefix is shared
// across rows. Copy a short message instead of cloning the hasher's CV stack.
// Keep the streaming suffix in place and overwrite it for the shorter hash.
#[derive(Clone, Copy)]
pub(super) enum IdentitySite {
    Anonymous {
        message: [u8; 32],
        end: u8,
        ordinal: u32,
    },
    General {
        owner: u16,
        record: usize,
    },
}

impl IdentitySite {
    pub(super) fn link(mount: &MountedBundle, owner: u16, record: usize) -> Option<Self> {
        let site = mount.bundle.rom.owners.get(&owner)?.records.get(record)?;
        let bundle = &mount.bundle.program;
        let symbol = bundle.string(site.symbol).unwrap_or_default().as_bytes();
        let mut message = [0; 32];
        // parent | tag | symbol | absent handle | lexical site
        let end = 10 + symbol.len() + 1;
        if bundle.string(site.handle).is_some() || end + 8 > message.len() {
            return Some(Self::General { owner, record });
        }
        message[8..10].copy_from_slice(&site.tag.to_le_bytes());
        message[10..end - 1].copy_from_slice(symbol);
        message[end..end + 8].copy_from_slice(&site.streaming_site.to_le_bytes());
        Some(Self::Anonymous {
            message,
            end: end as u8,
            ordinal: site.site_ordinal,
        })
    }

    pub(super) fn identity(
        self,
        mount: &MountedBundle,
        parent: SiteIdentity,
    ) -> Result<SiteIdentity, BundleError> {
        match self {
            Self::Anonymous {
                mut message,
                end,
                ordinal,
            } => {
                #[cfg(test)]
                FRAME_HASHES.update(|n| n + 2);
                let end = usize::from(end);
                message[..8].copy_from_slice(&parent.streaming.to_le_bytes());
                let streaming = blake3_64(&message[..end + 8]);
                message[..8].copy_from_slice(&parent.reload.to_le_bytes());
                message[end..end + 4].copy_from_slice(&ordinal.to_le_bytes());
                Ok(SiteIdentity {
                    reload: blake3_64(&message[..end + 4]),
                    streaming,
                })
            }
            Self::General { owner, record } => site_identity(
                &mount.bundle.program,
                parent,
                &mount.bundle.rom.owners[&owner],
                record,
            ),
        }
    }
}

pub(super) fn site_identity(
    bundle: &FretBundle,
    instance: SiteIdentity,
    owner: &Owner,
    record: usize,
) -> Result<SiteIdentity, BundleError> {
    let site = owner.records.get(record).ok_or(rom::INVALID)?;
    Ok(canonical(bundle, instance, site))
}

fn canonical(bundle: &FretBundle, instance: SiteIdentity, site: &rom::Record) -> SiteIdentity {
    let reload = site_key(bundle, instance, site, ReconcileMode::Reload);
    // Handled sites omit the lexical suffix. Anonymous sites encode different
    // widths (u32 and u64), even when their ordinals happen to compare equal.
    let streaming = if instance.reload == instance.streaming && bundle.string(site.handle).is_some()
    {
        reload
    } else {
        site_key(bundle, instance, site, ReconcileMode::Streaming)
    };
    SiteIdentity { reload, streaming }
}

fn site_key(
    bundle: &FretBundle,
    frame: SiteIdentity,
    site: &rom::Record,
    mode: ReconcileMode,
) -> u64 {
    let symbol = bundle.string(site.symbol);
    let handle = bundle.string(site.handle);
    let instance = frame.key(mode);
    #[cfg(test)]
    if site.tag == rom::NODE && site.flags & rom::NODE_COMPONENT == 0 {
        if handle.is_none() {
            NODE_HASHES.update(|n| n + 1);
        }
    } else {
        FRAME_HASHES.update(|n| n + 1);
    }
    let mut hash = Blake3Hasher::new();
    hash.update(&instance.to_le_bytes());
    hash.update(&site.tag.to_le_bytes());
    if let Some(symbol) = symbol {
        hash.update(symbol.as_bytes());
    }
    if let Some(handle) = handle {
        hash.update(&[1]);
        hash.update(handle.as_bytes());
    } else {
        hash.update(&[0]);
        match mode {
            ReconcileMode::Streaming => hash.update(&site.streaming_site.to_le_bytes()),
            ReconcileMode::Update | ReconcileMode::Reload => {
                hash.update(&site.site_ordinal.to_le_bytes())
            }
        };
    }
    let [a, b, c, d, e, f, g, h, ..] = hash.finalize();
    u64::from_le_bytes([a, b, c, d, e, f, g, h])
}

pub(super) fn scoped_identity(identity: u64, scope: u64) -> u64 {
    let mut bytes = [0; 16];
    bytes[..8].copy_from_slice(&identity.to_le_bytes());
    bytes[8..].copy_from_slice(&scope.to_le_bytes());
    blake3_64(&bytes)
}

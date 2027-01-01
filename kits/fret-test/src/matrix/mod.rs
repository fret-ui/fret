//! Runs a control contract against independently authored skins, input devices, and surface changes.
//!
//! Each cell starts with its own mounted surface and uses a caller-driven frame clock. Drivers
//! resolve logical endpoints through the fixture at the time of input, including after a reload.

#![forbid(unsafe_code)]

pub mod drivers;
pub mod harness;
#[cfg(feature = "cpu-golden")]
pub mod pages;
pub mod suites;

mod accesskit;
mod oracles;

pub use harness::{MatrixSession, MemoryFixtureAssets};

use std::{
    any::Any,
    ops::BitOr,
    panic::{AssertUnwindSafe, catch_unwind},
    time::Duration,
};

use fret_core::SeatId;
use fret_data::{DataStore, patch::CustomTagSpec};
use thiserror::Error;

use crate::TestError;

/// Skin implementation exercised by a contract run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SkinVariant {
    /// Shipped skin for the control.
    Official,
    /// Minimal alternative implementing the same contract.
    MinimalAlt,
    /// Independent skin with renamed endpoints.
    RenamedThirdParty,
}

/// Input route used for an interaction sequence.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Modality {
    /// Mouse pointer gestures.
    Mouse,
    /// Keyboard focus and activation.
    Keyboard,
    /// Touch contact gestures.
    Touch,
    /// Gamepad navigation on a specified seat.
    Gamepad(SeatId),
    /// Accessibility actions through the live AccessKit tree.
    AccessKit,
    /// Independent input from two seats.
    MultiSeat {
        /// Seat initiating the interaction.
        primary: SeatId,
        /// Second seat acting independently.
        secondary: SeatId,
    },
}

impl Modality {
    /// The acting seat for a single-target driver.
    pub fn seat(self) -> SeatId {
        match self {
            Self::Gamepad(seat) | Self::MultiSeat { primary: seat, .. } => seat,
            _ => SeatId::PRIMARY,
        }
    }
}

/// Environment or lifecycle variation applied to one run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Perturbation {
    /// Unmodified fixture environment.
    Baseline,
    /// Right-to-left layout direction.
    Rtl,
    /// Enable high-contrast presentation.
    HighContrast,
    /// Request reduced motion.
    ReducedMotion,
    /// Double the text scale.
    TextScale2x,
    /// Interrupt interaction with window focus loss.
    WindowBlur,
    /// Reload the fixture during an interaction.
    MidGestureHotReload,
}

impl Perturbation {
    fn needs_checkpoint(self) -> bool {
        matches!(self, Self::WindowBlur | Self::MidGestureHotReload)
    }
}

/// Independently selectable audits for each presented frame of a step.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OracleMask(u8);

impl OracleMask {
    /// Disable all optional frame audits.
    pub const NONE: Self = Self(0);
    /// Check focus ownership and containment.
    pub const FOCUS_SCOPE: Self = Self(1 << 0);
    /// Validate the published accessibility tree.
    pub const ACCESS_KIT: Self = Self(1 << 1);
    /// Check interaction transaction invariants.
    pub const TRANSACTIONS: Self = Self(1 << 2);
    /// Require the surface to settle within budget.
    pub const QUIESCENCE: Self = Self(1 << 3);
    /// Validate retained node relationships.
    pub const RETAINED_TOPOLOGY: Self = Self(1 << 4);
    /// Enable every available frame audit.
    pub const ALL: Self = Self((1 << 5) - 1);

    /// Whether every requested audit is enabled.
    pub const fn contains(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }

    /// Returns a mask with the specified audits removed.
    pub const fn without(self, other: Self) -> Self {
        Self(self.0 & !other.0)
    }
}

impl BitOr for OracleMask {
    type Output = Self;

    fn bitor(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }
}

/// Frame checks and timing budget applied to each interaction.
#[derive(Clone, Copy, Debug)]
#[non_exhaustive]
pub struct StepOracles {
    /// Set of audits enabled for this step.
    pub mask: OracleMask,
    /// Virtual time advanced per settling frame.
    pub frame_step: Duration,
    /// Maximum frames per interaction, including the first presentation.
    pub frame_budget: usize,
}

impl StepOracles {
    /// Selects the audits enabled for each step.
    #[must_use]
    pub fn with_mask(mut self, mask: OracleMask) -> Self {
        self.mask = mask;
        self
    }

    /// Sets the virtual time advanced per settling frame.
    #[must_use]
    pub fn with_frame_step(mut self, frame_step: Duration) -> Self {
        self.frame_step = frame_step;
        self
    }

    /// Sets the maximum frames per interaction, including the first presentation.
    #[must_use]
    pub fn with_frame_budget(mut self, frame_budget: usize) -> Self {
        self.frame_budget = frame_budget;
        self
    }
}

impl Default for StepOracles {
    fn default() -> Self {
        Self {
            mask: OracleMask::ALL,
            frame_step: Duration::from_millis(16),
            frame_budget: 64,
        }
    }
}

/// A skin's location for an endpoint named by a contract.
#[derive(Clone, Copy, Debug)]
pub enum Locator<'a> {
    /// Resolve an explicit test identifier.
    TestId(&'a str),
    /// Resolve an authored retained key.
    Key(&'a str),
    /// A singleton private part on a Base controller identified by its retained key.
    Part {
        /// Key of the controller owning the part.
        owner_key: &'a str,
        /// Private singleton part name.
        part: &'static str,
    },
    /// A repeated part selected by its authored item key, encoded with [`fret_base::RowKey::focus_key`].
    ItemPart {
        /// Key of the controller owning the collection.
        owner_key: &'a str,
        /// Repeated part name within the controller.
        part: &'static str,
        /// Encoded focus key of the requested item.
        item_key: &'a str,
    },
    /// A repeated part selected by zero-based mount order on a Base controller.
    NthPart {
        /// Key of the controller owning the repeated parts.
        owner_key: &'a str,
        /// Name shared by the repeated parts.
        part: &'static str,
        /// Zero-based occurrence in mount order.
        index: usize,
    },
    /// A mounted virtual row on a `tree_view` controller identified by its logical row key.
    TreeRow {
        /// Key of the tree view controller.
        owner_key: &'a str,
        /// Logical key of the mounted row.
        row_key: &'a str,
    },
    /// A unique mounted Base controller matched by key, test-id, or canonical control tag.
    Control(&'a str),
}

/// Sources and runtime descriptors for one skin. Logical endpoint names are shared by suites.
#[derive(Clone, Copy, Debug)]
pub struct SkinFixture<'a> {
    /// Skin identity reported in matrix failures.
    pub variant: SkinVariant,
    entry: &'a str,
    template: &'a str,
    size: (f32, f32),
    assets: MemoryFixtureAssets<'a>,
    locators: &'a [(&'a str, Locator<'a>)],
    reload: &'a [(&'a str, &'a str)],
    custom_tags: &'a [CustomTagSpec],
    store: fn() -> DataStore,
}

impl<'a> SkinFixture<'a> {
    /// Pairs an in-memory template and logical size with named endpoint locators.
    pub fn new(
        variant: SkinVariant,
        entry: &'a str,
        template: &'a str,
        size: (f32, f32),
        assets: MemoryFixtureAssets<'a>,
        locators: &'a [(&'a str, Locator<'a>)],
    ) -> Self {
        Self {
            variant,
            entry,
            template,
            size,
            assets,
            locators,
            reload: &[],
            custom_tags: &[],
            store: DataStore::new,
        }
    }

    /// Supplies replacement bytes for the in-place reload, usually for one source module.
    #[must_use]
    pub fn with_reload(mut self, files: &'a [(&'a str, &'a str)]) -> Self {
        self.reload = files;
        self
    }

    /// Registers additional third-party authored tags alongside Base's canonical descriptors.
    #[must_use]
    pub fn with_custom_tags(mut self, tags: &'a [CustomTagSpec]) -> Self {
        self.custom_tags = tags;
        self
    }

    /// Creates independent host data for every matrix cell.
    #[must_use]
    pub fn with_store(mut self, store: fn() -> DataStore) -> Self {
        self.store = store;
        self
    }
}

/// Input routes, perturbations and audits for a contract matrix.
#[derive(Clone, Copy, Debug)]
#[non_exhaustive]
pub struct MatrixConfig<'a> {
    /// Input routes to run for each fixture.
    pub modalities: &'a [Modality],
    /// Variations to combine with each input route.
    pub perturbations: &'a [Perturbation],
    /// Checks and settling limits for each interaction.
    pub oracles: StepOracles,
}

impl<'a> MatrixConfig<'a> {
    /// Sets the input routes to run for each fixture.
    #[must_use]
    pub fn with_modalities(mut self, modalities: &'a [Modality]) -> Self {
        self.modalities = modalities;
        self
    }

    /// Sets the variations to combine with each input route.
    #[must_use]
    pub fn with_perturbations(mut self, perturbations: &'a [Perturbation]) -> Self {
        self.perturbations = perturbations;
        self
    }

    /// Sets the checks and settling limits for each interaction.
    #[must_use]
    pub fn with_oracles(mut self, oracles: StepOracles) -> Self {
        self.oracles = oracles;
        self
    }
}

impl Default for MatrixConfig<'_> {
    fn default() -> Self {
        Self {
            modalities: &[Modality::Mouse, Modality::Keyboard, Modality::AccessKit],
            perturbations: &[Perturbation::Baseline],
            oracles: StepOracles::default(),
        }
    }
}

/// Failure during fixture setup or an audited interaction.
#[derive(Debug, Error)]
pub enum StepError {
    /// The underlying headless tester failed.
    #[error(transparent)]
    Test(#[from] TestError),
    /// A fixture or control contract was violated.
    #[error("{0}")]
    Contract(String),
    /// An enabled invariant check failed.
    #[error("{name} oracle: {detail}")]
    Oracle {
        /// Identifier of the failed check.
        name: &'static str,
        /// Observation that violated the invariant.
        detail: String,
    },
}

impl StepError {
    /// Reports a fixture or interaction contract violation.
    pub fn contract(message: impl Into<String>) -> Self {
        Self::Contract(message.into())
    }

    fn oracle(name: &'static str, detail: impl Into<String>) -> Self {
        Self::Oracle {
            name,
            detail: detail.into(),
        }
    }
}

/// Failure annotated with the precise matrix cell and step.
#[derive(Debug, Error)]
#[error(
    "{case} [skin={skin:?}, modality={modality:?}, perturbation={perturbation:?}, step_index={step_index} ({step})] {source}"
)]
pub struct MatrixFailure {
    case: String,
    skin: SkinVariant,
    modality: Modality,
    perturbation: Perturbation,
    step_index: usize,
    step: String,
    source: Box<StepError>,
}

impl MatrixFailure {
    /// Attaches the failing matrix cell and step to an error.
    pub fn new(
        case: impl Into<String>,
        skin: SkinVariant,
        modality: Modality,
        perturbation: Perturbation,
        step_index: usize,
        step: impl Into<String>,
        source: StepError,
    ) -> Self {
        Self {
            case: case.into(),
            skin,
            modality,
            perturbation,
            step_index,
            step: step.into(),
            source: Box::new(source),
        }
    }

    /// Contract case being executed.
    pub fn case(&self) -> &str {
        &self.case
    }

    /// Skin implementation under test.
    pub fn skin(&self) -> SkinVariant {
        self.skin
    }

    /// Active input route.
    pub fn modality(&self) -> Modality {
        self.modality
    }

    /// Environmental variation applied to the fixture.
    pub fn perturbation(&self) -> Perturbation {
        self.perturbation
    }

    /// Zero denotes mount and initial presentation. Interaction steps start at one.
    pub fn step_index(&self) -> usize {
        self.step_index
    }

    /// Description of the failed step.
    pub fn step(&self) -> &str {
        &self.step
    }

    /// Underlying contract, tester or audit error.
    pub fn source(&self) -> &StepError {
        &self.source
    }

    /// Takes the underlying error without its matrix context.
    pub fn into_source(self) -> StepError {
        *self.source
    }
}

/// A fixture with lazy, per-revision compilation shared across contract runs.
#[derive(Debug)]
pub struct PreparedSkin<'a> {
    fixture: SkinFixture<'a>,
    cache: harness::FixtureCache,
}

impl<'a> PreparedSkin<'a> {
    /// Selects another exported component from this module for subsequent cells.
    pub fn set_template(&mut self, template: &'a str) {
        self.fixture.template = template;
    }
}

impl<'a> SkinFixture<'a> {
    /// Binds the cache to these immutable sources, replacements and tag descriptors.
    pub fn prepare(self) -> PreparedSkin<'a> {
        PreparedSkin {
            fixture: self,
            cache: Default::default(),
        }
    }
}

/// Runs control contracts across configured fixture combinations.
#[derive(Debug)]
pub struct MatrixRunner<'a> {
    config: MatrixConfig<'a>,
}

impl<'a> MatrixRunner<'a> {
    /// Creates a runner with the supplied matrix dimensions and audits.
    pub fn new(config: MatrixConfig<'a>) -> Self {
        Self { config }
    }

    /// Runs the Cartesian product in fixture, modality, then perturbation order.
    /// Returns the number of cells that passed, or the first failure with its coordinates.
    pub fn run(
        &self,
        case: &str,
        fixtures: &[SkinFixture<'_>],
        contract: impl FnMut(&mut MatrixSession<'_>) -> Result<(), StepError>,
    ) -> Result<usize, MatrixFailure> {
        let mut skins: Vec<_> = fixtures.iter().copied().map(SkinFixture::prepare).collect();
        self.run_prepared(case, &mut skins, contract)
    }

    /// Reuses compilation across cases and runners while mounting every cell afresh.
    pub fn run_prepared(
        &self,
        case: &str,
        skins: &mut [PreparedSkin<'_>],
        mut contract: impl FnMut(&mut MatrixSession<'_>) -> Result<(), StepError>,
    ) -> Result<usize, MatrixFailure> {
        let mut passed = 0;
        for skin in skins {
            let fixture = skin.fixture;
            for &modality in self.config.modalities {
                for &perturbation in self.config.perturbations {
                    let failure = |step_index, step: &str, error| {
                        MatrixFailure::new(
                            case,
                            fixture.variant,
                            modality,
                            perturbation,
                            step_index,
                            step,
                            error,
                        )
                    };
                    let mut session = catch_contract(|| {
                        MatrixSession::mount_cell(
                            fixture,
                            modality,
                            perturbation,
                            self.config.oracles,
                            &mut skin.cache,
                        )
                    })
                    .map_err(|error| failure(0, "mount", error))?;
                    catch_contract(|| contract(&mut session).and_then(|()| session.finish()))
                        .map_err(|error| {
                            failure(session.step_index(), session.step_name(), error)
                        })?;
                    passed += 1;
                }
            }
        }
        Ok(passed)
    }
}

fn catch_contract<T>(operation: impl FnOnce() -> Result<T, StepError>) -> Result<T, StepError> {
    catch_unwind(AssertUnwindSafe(operation))
        .map_err(|error| StepError::contract(panic_message(&*error)))?
}

fn panic_message(error: &(dyn Any + Send)) -> &str {
    error
        .downcast_ref::<String>()
        .map(String::as_str)
        .or_else(|| error.downcast_ref::<&str>().copied())
        .unwrap_or("non-string panic payload")
}

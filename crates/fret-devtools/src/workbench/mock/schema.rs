use std::collections::BTreeMap;

use fret_data::{BlueprintError, UiValue, ValueKind, patch::CompiledModule};
use smol_str::SmolStr;

// Expanding linked members into editor fields can multiply the graph's size.
// Keep the expansion bounded even for a trusted compiled module.
const MAX_EDITOR_TYPES: usize = 4096;
const MAX_EDITOR_DEPTH: usize = 126;

/// Numeric representation preserved when a mock editor constructs a sample.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MockNumber {
    /// Signed 64-bit integer value.
    Int,
    /// Unsigned 64-bit integer value.
    Unsigned,
    /// Double-precision floating-point value.
    Number,
}

impl MockNumber {
    pub(super) fn sample(self, zero: bool) -> UiValue {
        let number = u8::from(!zero);
        match self {
            Self::Int => UiValue::I64(i64::from(number)),
            Self::Unsigned => UiValue::U64(u64::from(number)),
            Self::Number => UiValue::F64(f64::from(number)),
        }
    }
}

/// One named member of a structured mock input.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MockField {
    pub(crate) name: SmolStr,
    pub(crate) input: MockInput,
}

impl MockField {
    /// Pairs a record field name with its mock editor.
    pub const fn new(name: SmolStr, input: MockInput) -> Self {
        Self { name, input }
    }

    /// Declared field name used as the object key.
    pub const fn name(&self) -> &SmolStr {
        &self.name
    }

    /// Editor description for the field's linked type.
    pub const fn input(&self) -> &MockInput {
        &self.input
    }
}

/// Enum case offered by the mock editor with its optional payload shape.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MockVariant {
    pub(crate) name: SmolStr,
    pub(crate) payload: Option<MockInput>,
    pub(crate) named_fields: bool,
}

impl MockVariant {
    /// Describes an enum case and its optional payload editor.
    pub const fn new(name: SmolStr, payload: Option<MockInput>, named_fields: bool) -> Self {
        Self {
            name,
            payload,
            named_fields,
        }
    }

    /// Declared case name used in the action wire representation.
    pub const fn name(&self) -> &SmolStr {
        &self.name
    }

    /// Editor for the case argument, absent for a unit case.
    pub const fn payload(&self) -> Option<&MockInput> {
        self.payload.as_ref()
    }

    /// The case uses the `fields` wrapper around its payload object.
    pub const fn named_fields(&self) -> bool {
        self.named_fields
    }

    /// Supplies a named action-wire value for this choice when a payload fixture is available.
    pub fn sample(&self) -> Option<UiValue> {
        self.sample_for(SampleFormat::ActionWire, 0)
    }

    fn sample_for(&self, format: SampleFormat, ordinal: usize) -> Option<UiValue> {
        let name = self.name.as_str();
        let Some(input) = &self.payload else {
            return Some(format.variant(ordinal, name, None));
        };
        let mut value = input.sample_for(format)?;
        if self.named_fields && matches!(format, SampleFormat::ActionWire) {
            value = case("fields", value);
        }
        Some(format.variant(ordinal, name, Some(value)))
    }
}

#[derive(Clone, Copy)]
enum SampleFormat {
    ActionWire,
    Extern,
}

impl SampleFormat {
    fn variant(self, ordinal: usize, name: &str, payload: Option<UiValue>) -> UiValue {
        let tag = UiValue::U64(ordinal as u64);
        match (self, payload) {
            (Self::ActionWire, None) => name.into(),
            (Self::ActionWire, Some(value)) => case(name, value),
            (Self::Extern, None) => tag,
            (Self::Extern, Some(value)) => UiValue::List([tag, value].into()),
        }
    }
}

/// An editor description derived from the linked type of an extern or action payload.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum MockInput {
    /// Numeric control retaining the linked number representation.
    Slider(MockNumber),
    /// Boolean switch.
    Toggle,
    /// String entry for a text value.
    Text,
    /// Choice of a declared case and its optional payload.
    Enum(Vec<MockVariant>),
    /// List editor with the supplied element shape.
    MultiSelect(Box<Self>),
    /// The editor can supply `Same(value)`, `SameNull`, `Mixed` or `Unavailable(reason)`.
    Consensus(Box<Self>),
    /// Editor accepting either an explicit null or the inner value.
    Nullable(Box<Self>),
    /// Structured editor composed of named member controls.
    Fields(Vec<MockField>),
    /// The linked type has no editor projection or exceeds the projection budget.
    Other,
}

impl MockInput {
    pub(super) fn nonnull(&self) -> &Self {
        match self {
            Self::Nullable(input) => input,
            _ => self,
        }
    }

    /// Supplies a typed starting value in the action-wire representation.
    pub fn sample(&self) -> Option<UiValue> {
        self.sample_for(SampleFormat::ActionWire)
    }

    fn sample_for(&self, format: SampleFormat) -> Option<UiValue> {
        Some(match self {
            Self::Slider(number) => number.sample(false),
            Self::Toggle => UiValue::Bool(false),
            Self::Text => "Preview text".into(),
            Self::Enum(variants) => variants
                .iter()
                .enumerate()
                .find_map(|(index, variant)| variant.sample_for(format, index))?,
            Self::MultiSelect(_) => UiValue::List([].into()),
            Self::Consensus(input) => input.sample_for(format).map_or_else(
                || format.variant(2, "Mixed", None),
                |value| format.variant(0, "Same", Some(value)),
            ),
            Self::Nullable(_) => UiValue::Null,
            Self::Fields(fields) => UiValue::Object(
                fields
                    .iter()
                    .map(|field| Some((field.name.clone(), field.input.sample_for(format)?)))
                    .collect::<Option<BTreeMap<_, _>>>()?
                    .into(),
            ),
            Self::Other => return None,
        })
    }

    fn linked(module: &CompiledModule, ty: u16) -> Self {
        let mut remaining = MAX_EDITOR_TYPES;
        Self::project(module, ty, &mut remaining, 0).unwrap_or(Self::Other)
    }

    fn project(
        module: &CompiledModule,
        ty: u16,
        remaining: &mut usize,
        depth: usize,
    ) -> Option<Self> {
        if depth >= MAX_EDITOR_DEPTH {
            return None;
        }
        *remaining = remaining.checked_sub(1)?;
        let depth = depth + 1;
        let shape = module.bundle_host_type(ty)?;
        if let Some(inner) = shape.nonnull {
            return Some(Self::Nullable(Box::new(Self::project(
                module, inner, remaining, depth,
            )?)));
        }
        if let Some(element) = shape.element() {
            return Some(Self::MultiSelect(Box::new(Self::project(
                module, element, remaining, depth,
            )?)));
        }
        if let Some(fields) = shape.struct_fields() {
            return Some(Self::Fields(
                fields
                    .map(|field| {
                        let (name, ty) = field?;
                        Some(MockField {
                            name: name.into(),
                            input: Self::project(module, ty, remaining, depth)?,
                        })
                    })
                    .collect::<Option<_>>()?,
            ));
        }
        if let Some((name, cases)) = shape.cases() {
            if let Some(inner) = consensus_type(module, name, cases) {
                return Some(Self::Consensus(Box::new(Self::project(
                    module, inner, remaining, depth,
                )?)));
            }
            *remaining = remaining.checked_sub(cases.len())?;
            return Some(Self::Enum(
                cases
                    .iter()
                    .map(|(name, ty)| {
                        let (payload, named_fields) = match *ty {
                            Some(ty) => {
                                let named = module
                                    .bundle_host_type(ty)?
                                    .fields()
                                    .is_some_and(|(_, named)| named);
                                let input = Self::project(
                                    module,
                                    ty,
                                    remaining,
                                    depth + usize::from(named),
                                )?;
                                (Some(input), named)
                            }
                            None => (None, false),
                        };
                        Some(MockVariant {
                            name: name.as_str().into(),
                            payload,
                            named_fields,
                        })
                    })
                    .collect::<Option<_>>()?,
            ));
        }
        Some(match shape.scalar {
            Some(ValueKind::Bool) => Self::Toggle,
            Some(ValueKind::Str) => Self::Text,
            Some(ValueKind::I64) => Self::Slider(MockNumber::Int),
            Some(ValueKind::U64) => Self::Slider(MockNumber::Unsigned),
            Some(ValueKind::F64) => Self::Slider(MockNumber::Number),
            _ => Self::Other,
        })
    }
}

fn consensus_type(
    module: &CompiledModule,
    name: &str,
    cases: &[(String, Option<u16>)],
) -> Option<u16> {
    let [
        (same, Some(inner)),
        (same_null, None),
        (mixed, None),
        (unavailable, Some(reason)),
    ] = cases
    else {
        return None;
    };
    (name.rsplit("::").next() == Some("Consensus")
        && same == "Same"
        && same_null == "SameNull"
        && mixed == "Mixed"
        && unavailable == "Unavailable"
        && module
            .bundle_host_type(*reason)
            .is_some_and(|shape| shape.nonnull.is_none() && shape.scalar == Some(ValueKind::Str)))
    .then_some(*inner)
}

fn case(name: &str, value: UiValue) -> UiValue {
    UiValue::Object(BTreeMap::from([(name.into(), value)]).into())
}

/// Host input declaration projected into the preview's editable schema.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MockExtern {
    pub(crate) path: SmolStr,
    pub(crate) input: MockInput,
    pub(crate) read_only: bool,
    pub(crate) bound: bool,
}

impl MockExtern {
    /// Describes a mock store binding and its access policy.
    pub const fn new(path: SmolStr, input: MockInput, read_only: bool, bound: bool) -> Self {
        Self {
            path,
            input,
            read_only,
            bound,
        }
    }

    /// Declared path used to locate the host binding.
    pub const fn path(&self) -> &SmolStr {
        &self.path
    }

    /// Editor derived from the extern's linked value type.
    pub const fn input(&self) -> &MockInput {
        &self.input
    }

    /// Indicates that the authored UI may only read this path.
    pub const fn read_only(&self) -> bool {
        self.read_only
    }

    /// Whether the mounted preview has a public host binding for this declaration.
    pub const fn bound(&self) -> bool {
        self.bound
    }

    /// Supplies a typed starting value in the v1 host binding representation.
    pub fn sample(&self) -> Option<UiValue> {
        self.input.sample_for(SampleFormat::Extern)
    }
}

/// Declared host action with its preview registration and payload metadata.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MockAction {
    pub(crate) name: SmolStr,
    pub(crate) payload: Option<MockInput>,
    pub(crate) bound: bool,
}

impl MockAction {
    /// Describes an action and the input needed to invoke it.
    pub const fn new(name: SmolStr, payload: Option<MockInput>, bound: bool) -> Self {
        Self {
            name,
            payload,
            bound,
        }
    }

    /// Action name used for host dispatch and wire envelopes.
    pub const fn name(&self) -> &SmolStr {
        &self.name
    }

    /// Unit actions have no payload. Unavailable payload shapes use [`MockInput::Other`].
    pub const fn payload(&self) -> Option<&MockInput> {
        self.payload.as_ref()
    }

    /// Whether the host registered the action on the mounted preview.
    pub const fn bound(&self) -> bool {
        self.bound
    }
}

pub(super) fn scan(
    module: &CompiledModule,
) -> Result<(Vec<MockExtern>, Vec<MockAction>), BlueprintError> {
    let mut externs: Vec<_> = module
        .public_bundle_externs()?
        .into_iter()
        .map(|(path, read_only, ty)| MockExtern {
            path: path.into(),
            input: MockInput::linked(module, ty),
            read_only,
            bound: false,
        })
        .collect();
    externs.sort_unstable_by(|left, right| left.path.cmp(&right.path));
    let mut actions: Vec<_> = module
        .bundle_actions()
        .into_iter()
        .filter_map(|action| {
            Some(MockAction {
                name: action.name()?.into(),
                bound: false,
                payload: (action.descriptor().payload_layout_hash() != 0).then(|| {
                    action
                        .payload_type()
                        .map_or(MockInput::Other, |ty| MockInput::linked(module, ty))
                }),
            })
        })
        .collect();
    actions.sort_unstable_by(|left, right| left.name.cmp(&right.name));
    Ok((externs, actions))
}

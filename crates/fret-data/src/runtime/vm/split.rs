use std::cell::Cell;

use super::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::runtime) struct SplitLet {
    pub(in crate::runtime) slot: u16,
    pub(in crate::runtime) dag: u32,
    pub(in crate::runtime) ty: u16,
}

#[derive(Default)]
struct SplitScratch {
    values: Vec<Option<VmResult<UiValue>>>,
    pending: Vec<(u32, Option<usize>)>,
}

thread_local! {
    static SPLIT_SCRATCH: Cell<SplitScratch> = const { Cell::new(SplitScratch {
        values: Vec::new(), pending: Vec::new(),
    }) };
}

pub(in crate::runtime) fn evaluate_split(
    bundle: &FretBundle,
    root: u32,
    inputs: &impl VmInputs,
    tree: &mut Scratch<'_>,
    allow_secret: bool,
    chunks: &[SplitLet],
) -> VmResult<UiValue> {
    // Take the buffers so reentrant evaluation never borrows the active stack.
    let mut scratch = SPLIT_SCRATCH.take();
    let result = scratch.evaluate(bundle, root, inputs, tree, allow_secret, chunks);
    scratch.values.clear();
    scratch.pending.clear();
    SPLIT_SCRATCH.set(scratch);
    result
}

impl SplitScratch {
    fn evaluate(
        &mut self,
        bundle: &FretBundle,
        root: u32,
        inputs: &impl VmInputs,
        tree: &mut Scratch<'_>,
        allow_secret: bool,
        chunks: &[SplitLet],
    ) -> VmResult<UiValue> {
        let Self { values, pending } = self;
        values.resize_with(chunks.len(), || None);
        pending.push((root, None));
        // Evaluate a slot only when the consuming DAG reaches its load. The
        // pending stack stays off the VM's register stack for long source chains.
        while let Some(&(dag, index)) = pending.last() {
            let scope = Inputs {
                parent: inputs,
                chunks,
                values,
                requested: Cell::new(None),
            };
            let result = evaluate_in_with(bundle, dag, &scope, tree, |result, tree| {
                result
                    .value()
                    .to_owned_value(tree, allow_secret || index.is_some())
            })
            .and_then(std::convert::identity);
            if let Some(dependency) = scope.requested.get() {
                let chunk = chunks.get(dependency).ok_or(VmFault::InvalidDag)?;
                if chunk.dag >= dag {
                    return Err(VmFault::InvalidDag);
                }
                pending.push((chunk.dag, Some(dependency)));
            } else if let Some(index) = index {
                *values.get_mut(index).ok_or(VmFault::InvalidDag)? = Some(result);
                pending.pop();
            } else {
                return result;
            }
        }
        Err(VmFault::InvalidDag)
    }
}

struct Inputs<'a, T> {
    parent: &'a T,
    chunks: &'a [SplitLet],
    values: &'a [Option<VmResult<UiValue>>],
    requested: Cell<Option<usize>>,
}

impl<T> Inputs<'_, T> {
    fn index(&self, slot: u16) -> Option<usize> {
        self.chunks
            .binary_search_by_key(&slot, |chunk| chunk.slot)
            .ok()
    }
}

impl<T: VmInputs> VmInputs for Inputs<'_, T> {
    fn keyed_entry(
        &self,
        table: crate::KeyedTableId,
        key: crate::store::keyed::KeyRef<'_>,
    ) -> Option<&UiValue> {
        self.parent.keyed_entry(table, key)
    }

    fn defer_state(&self, slot: u16) -> bool {
        if let Some(index) = self.index(slot)
            && self.values.get(index).is_some_and(Option::is_none)
        {
            self.requested.set(Some(index));
            return true;
        }
        false
    }

    fn load(&self, source: Source) -> Option<InputValue<'_>> {
        if source.opcode == OP_LOAD_STATE
            && let Some(index) = self.index(source.a)
        {
            let value = self.values.get(index)?.as_ref()?.as_ref().ok()?;
            return Some(InputValue {
                ty: self.chunks.get(index)?.ty,
                value: Input::Stored(value),
            });
        }
        self.parent.load(source)
    }

    fn source_fault(&self, source: Source) -> Option<VmFault> {
        if source.opcode == OP_LOAD_STATE
            && let Some(index) = self.index(source.a)
        {
            return self.values.get(index)?.as_ref()?.as_ref().err().copied();
        }
        self.parent.source_fault(source)
    }

    fn record_field<'a>(&self, ty: u16, value: &'a UiValue, ordinal: usize) -> Option<&'a UiValue> {
        self.parent.record_field(ty, value, ordinal)
    }

    fn viewport(&self) -> Option<ViewportMetrics> {
        self.parent.viewport()
    }

    fn root_font_size(&self) -> Option<f32> {
        self.parent.root_font_size()
    }

    fn density(&self) -> f32 {
        self.parent.density()
    }

    fn sandbox_limits(&self) -> Option<&crate::SandboxLimits> {
        self.parent.sandbox_limits()
    }

    fn allow_mod_hdr_headroom(&self) -> bool {
        self.parent.allow_mod_hdr_headroom()
    }

    fn localize(
        &self,
        request: LocaleRequest<'_>,
        scratch: &mut TextScratch<'_, '_>,
    ) -> Option<Localized> {
        self.parent.localize(request, scratch)
    }
}

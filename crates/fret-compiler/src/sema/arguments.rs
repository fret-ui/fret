//! Source-order actuals and declaration-order formals for a single call.
use crate::hir::{BodyHir, ExprId, HirArg, HirParam};

pub(crate) struct BoundArguments {
    // Keep duplicate bindings here too so every RHS gets its formal type.
    pub(crate) actual_to_formal: Vec<Option<usize>>,
    // A positional argument past this point has no legal formal, even if its
    // source index happens to be in bounds.
    first_named: Option<usize>,
    // First actual for each formal. Absent slots use the declaration default.
    pub(crate) supplied: Vec<Option<usize>>,
}

pub(crate) fn actual(arg: HirArg) -> Option<ExprId> {
    match arg {
        HirArg::Value(e) | HirArg::Named(_, e) | HirArg::Spread(e) => Some(e),
        _ => None,
    }
}

impl BoundArguments {
    pub(crate) fn bind(
        caller: &BodyHir,
        args: &[HirArg],
        callee: &BodyHir,
        params: &[HirParam],
    ) -> Self {
        Self::bind_by(args, params.len(), |k| {
            params
                .iter()
                .position(|p| callee.text(p.name) == caller.text(k))
        })
    }

    pub(super) fn bind_by(
        args: &[HirArg],
        arity: usize,
        named: impl Fn(crate::hir::Symbol) -> Option<usize>,
    ) -> Self {
        let mut supplied = vec![None; arity];
        let mut actual_to_formal = Vec::with_capacity(args.len());
        let mut first_named = None;
        for (i, arg) in args.iter().enumerate() {
            let formal = match *arg {
                HirArg::Value(_) if first_named.is_none() && i < arity => Some(i),
                HirArg::Named(k, _) => {
                    first_named.get_or_insert(i);
                    named(k)
                }
                _ => None,
            };
            if let Some(index) = formal {
                supplied[index].get_or_insert(i);
            }
            actual_to_formal.push(formal);
        }
        Self {
            actual_to_formal,
            first_named,
            supplied,
        }
    }

    pub(super) fn positional_after_named(&self, index: usize, arg: HirArg) -> bool {
        matches!(arg, HirArg::Value(_)) && self.first_named.is_some_and(|first| first < index)
    }

    pub(crate) fn missing(&self, params: &[HirParam]) -> impl Iterator<Item = usize> {
        params.iter().enumerate().filter_map(move |(i, p)| {
            (self.supplied[i].is_none() && p.default.is_none()).then_some(i)
        })
    }

    pub(crate) fn valid(&self, params: &[HirParam]) -> bool {
        self.supplied.iter().flatten().count() == self.actual_to_formal.len()
            && self.missing(params).next().is_none()
    }
}

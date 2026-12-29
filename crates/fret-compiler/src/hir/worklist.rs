//! Depth-first reductions with data-dependent child requests. Rust generates
//! the phase enum for each reducer from its suspension points. Only the top
//! frame runs. A child request transfers the exclusive pass borrow to the driver
//! and returns Pending, so polling never descends into another arena node.
//! There is no executor, wakeup or external I/O. The only suspension allowed
//! here is Frame::child. Completed frame storage is reused across siblings.
use std::{
    cell::Cell,
    future::poll_fn,
    ops::{Deref, DerefMut},
    task::{Context, Poll, Waker},
};

struct Work<'a, C, I, O> {
    pass: Cell<Option<&'a mut C>>,
    request: Cell<Option<I>>,
    result: Cell<Option<O>>,
}

pub(crate) struct Frame<'s, 'a, C, I, O> {
    work: &'s Work<'a, C, I, O>,
    pass: Option<&'a mut C>,
}

impl<C, I, O> Deref for Frame<'_, '_, C, I, O> {
    type Target = C;
    fn deref(&self) -> &C {
        self.pass.as_deref().expect("active reducer")
    }
}
impl<C, I, O> DerefMut for Frame<'_, '_, C, I, O> {
    fn deref_mut(&mut self) -> &mut C {
        self.pass.as_deref_mut().expect("active reducer")
    }
}
impl<C, I, O> Drop for Frame<'_, '_, C, I, O> {
    fn drop(&mut self) {
        if let Some(pass) = self.pass.take() {
            self.work.pass.set(Some(pass));
        }
    }
}

impl<C, I, O> Frame<'_, '_, C, I, O> {
    pub(crate) async fn child(&mut self, input: I) -> O {
        self.work.request.set(Some(input));
        self.work.pass.set(self.pass.take());
        poll_fn(|_| match self.work.result.take() {
            None => Poll::Pending,
            Some(output) => {
                self.pass = self.work.pass.take();
                Poll::Ready(output)
            }
        })
        .await
    }
}

pub(crate) fn run<'a, C, I, O>(
    pass: &'a mut C,
    root: I,
    reduce: impl for<'s> AsyncFn(Frame<'s, 'a, C, I, O>, I) -> O,
) -> O {
    let work = Work {
        pass: Cell::new(Some(pass)),
        request: Cell::new(None),
        result: Cell::new(None),
    };
    let mut cx = Context::from_waker(Waker::noop());
    let start = |input| {
        reduce(
            Frame {
                work: &work,
                pass: work.pass.take(),
            },
            input,
        )
    };
    // A leaf does not allocate. All depth-dependent storage is on the heap.
    let mut first = std::pin::pin!(start(root));
    let mut frames = Vec::new();
    let mut depth = 0;
    let mut status = first.as_mut().poll(&mut cx);
    loop {
        match status {
            Poll::Pending => {
                let next = start(work.request.take().expect("missing child request"));
                if depth == frames.len() {
                    frames.push(Box::pin(next));
                } else {
                    frames[depth].set(next);
                }
                depth += 1;
            }
            Poll::Ready(value) => {
                if depth == 0 {
                    return value;
                }
                work.result.set(Some(value));
                depth -= 1;
            }
        }
        let active = if depth == 0 {
            first.as_mut()
        } else {
            frames[depth - 1].as_mut()
        };
        status = active.poll(&mut cx);
    }
}

use super::{BinaryOp, BodyHir, ExprId, HirExpr, UnaryOp};

/// Left-to-right scalar proofs, with an optional short circuit after the left operand.
/// An unknown value can still be decisive in combination with a known sibling.
pub(crate) fn fold_ops<T: Copy>(
    body: &BodyHir,
    root: ExprId,
    atom: impl Fn(HirExpr) -> Option<T>,
    unary: impl Fn(UnaryOp, T) -> Option<T>,
    skip_right: impl Fn(BinaryOp, Option<T>) -> bool,
    binary: impl Fn(BinaryOp, Option<T>, Option<T>) -> Option<T>,
) -> Option<T> {
    enum Op<T> {
        Unary(UnaryOp),
        Left(BinaryOp, ExprId),
        Right(BinaryOp, Option<T>),
    }
    let mut pending = Vec::new();
    let mut id = root;
    loop {
        let mut value = match body.exprs().get(id).copied() {
            Some(HirExpr::Group(child)) => {
                id = child;
                continue;
            }
            Some(HirExpr::Unary { op, expr }) => {
                pending.push(Op::Unary(op));
                id = expr;
                continue;
            }
            Some(HirExpr::Binary { op, lhs, rhs }) => {
                pending.push(Op::Left(op, rhs));
                id = lhs;
                continue;
            }
            expr => expr.and_then(&atom),
        };
        loop {
            match pending.pop() {
                Some(Op::Unary(op)) => value = value.and_then(|v| unary(op, v)),
                Some(Op::Left(op, rhs)) => {
                    if !skip_right(op, value) {
                        pending.push(Op::Right(op, value));
                        id = rhs;
                        break;
                    }
                }
                Some(Op::Right(op, left)) => value = binary(op, left, value),
                None => return value,
            }
        }
    }
}

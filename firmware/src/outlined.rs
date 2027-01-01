//! A future polled in a stack frame of its own.
//!
//! An async function has one stack frame for all its polls, and the compiler inlines into it the
//! futures it awaits: whatever any of them has on the stack is room in that frame for good, under
//! everything the function ever calls. For an app's main loop, which everything else runs on top of,
//! that is stack nobody else can use. Two habits keep it small (docs/firmware/taf.md, "RAM"):
//!
//! * the start (the radio's bring-up, the reads of the store) and rare work are awaited [`Outlined`];
//! * something big that the start makes is written where it stays (`&mut Option<T>`), not returned:
//!   a returned value passes through the frame of the caller.

use core::future::Future;
use core::pin::Pin;
use core::task::{Context, Poll};

/// The future in it is polled in a stack frame of its own, which is gone between its polls and
/// after it.
pub struct Outlined<F>(pub F);

impl<F: Future> Future for Outlined<F> {
    type Output = F::Output;

    #[inline(never)]
    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<F::Output> {
        // SAFETY: the pin is projected to the only field, which is never moved out.
        unsafe { self.map_unchecked_mut(|s| &mut s.0) }.poll(cx)
    }
}

//! In place of `firmware/src/rt/stack.rs`: the computer's stack says nothing about the module's.

pub fn paint() {}

pub fn total() -> usize {
    0
}

pub fn used() -> usize {
    0
}

pub fn free() -> usize {
    0
}

pub fn previous_used() -> Option<usize> {
    None
}

pub fn flip_link_layout() -> bool {
    true
}

//! Power-of-two free lists over one host-provided arena. The host serialises every call.
use core::alloc::{GlobalAlloc, Layout};
use core::cell::UnsafeCell;
use core::ptr::null_mut;

struct State {
    spare: usize,
    next: usize,
    end: usize,
    free: [usize; 64],
}

pub struct Arena(UnsafeCell<State>);
// SAFETY: the Go host holds one lock around every entry into the image.
unsafe impl Sync for Arena {}

const fn class(l: &Layout) -> usize {
    let n = if l.size() > l.align() {
        l.size()
    } else {
        l.align()
    };
    if n < 16 { 16 } else { n.next_power_of_two() }
}

impl Arena {
    pub const fn new() -> Self {
        Self(UnsafeCell::new(State {
            spare: 0,
            next: 0,
            end: 0,
            free: [0; 64],
        }))
    }
    /// Freed bytes waiting for reuse.
    pub unsafe fn spare(&self) -> usize {
        unsafe { (*self.0.get()).spare }
    }
    pub unsafe fn init(&self, start: usize, len: usize) {
        unsafe {
            *self.0.get() = State {
                spare: 0,
                next: start,
                end: start + len,
                free: [0; 64],
            }
        }
    }
}

unsafe impl GlobalAlloc for Arena {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        let s = unsafe { &mut *self.0.get() };
        let n = class(&l);
        let list = &mut s.free[n.trailing_zeros() as usize];
        if *list != 0 {
            let p = *list as *mut usize;
            *list = unsafe { *p };
            s.spare -= n;
            return p.cast();
        }
        let align = l.align().max(16);
        let p = (s.next + align - 1) & !(align - 1);
        if n > s.end.saturating_sub(p) {
            return null_mut();
        }
        s.next = p + n;
        p as *mut u8
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        let s = unsafe { &mut *self.0.get() };
        let n = class(&l);
        s.spare += n;
        let list = &mut s.free[n.trailing_zeros() as usize];
        unsafe { *p.cast::<usize>() = *list };
        *list = p as usize;
    }
    unsafe fn realloc(&self, p: *mut u8, l: Layout, n: usize) -> *mut u8 {
        let new = unsafe { Layout::from_size_align_unchecked(n, l.align()) };
        if class(&new) == class(&l) {
            return p;
        }
        unsafe {
            let q = self.alloc(new);
            if !q.is_null() {
                core::ptr::copy_nonoverlapping(p, q, l.size().min(n));
                self.dealloc(p, l);
            }
            q
        }
    }
}

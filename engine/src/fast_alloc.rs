//! A small-object allocator for the simulator's binaries (`#[path]`-included by each one, so the
//! library stays free of it).
//!
//! The search makes and drops a great many small `Vec`s, almost always on one thread. Each thread
//! here keeps a free list per size class (16-byte steps up to 4 KB) and carves new blocks from its
//! own chunk, so an allocation or a free is a few instructions with no lock and no shared counter:
//! parallel games don't slow each other down in the allocator. Anything larger goes to the system.
//!
//! Blocks stay on the free list of the thread that frees them, and chunks are never handed back,
//! so a process keeps its peak small-object memory until it exits. That suits a batch job whose
//! threads live as long as it does. Addresses can't affect play: nothing in the engine sorts or
//! hashes by address.
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::ptr;

const CLASS_BYTES: usize = 16;
const MAX_SMALL: usize = 4096;
const CLASSES: usize = MAX_SMALL / CLASS_BYTES;
const CHUNK_BYTES: usize = 1 << 18;

struct ThreadCache {
    free: [Cell<*mut u8>; CLASSES],
    bump: Cell<*mut u8>,
    bump_left: Cell<usize>,
}

thread_local! {
    // `const` and no `Drop`: reading it is one TLS access and never allocates.
    static CACHE: ThreadCache = const {
        ThreadCache {
            free: [const { Cell::new(ptr::null_mut()) }; CLASSES],
            bump: Cell::new(ptr::null_mut()),
            bump_left: Cell::new(0),
        }
    };
}

#[inline(always)]
fn is_small(size: usize, align: usize) -> bool {
    size <= MAX_SMALL && align <= CLASS_BYTES
}

#[inline(always)]
fn class_of(size: usize) -> usize {
    (size.max(1) - 1) / CLASS_BYTES
}

impl ThreadCache {
    /// Slow path: carve a block of this class from the thread's chunk.
    #[cold]
    #[inline(never)]
    fn carve(&self, class: usize) -> *mut u8 {
        let bytes = (class + 1) * CLASS_BYTES;
        if self.bump_left.get() < bytes {
            // Whatever is left of the old chunk stays unused: at most 4 KB of 256 KB.
            // SAFETY: the layout has a nonzero size and a valid alignment.
            let chunk = unsafe { System.alloc(Layout::from_size_align_unchecked(CHUNK_BYTES, CLASS_BYTES)) };
            if chunk.is_null() {
                return chunk;
            }
            self.bump.set(chunk);
            self.bump_left.set(CHUNK_BYTES);
        }
        let block = self.bump.get();
        // SAFETY: `bytes` fits in what is left of the chunk.
        self.bump.set(unsafe { block.add(bytes) });
        self.bump_left.set(self.bump_left.get() - bytes);
        block
    }
}

/// The allocator: `#[global_allocator] static GLOBAL: FastAlloc = FastAlloc;`.
pub struct FastAlloc;

// SAFETY: blocks of one class are all `(class + 1) * 16` bytes and 16-aligned, overlap no other live
// allocation, and `dealloc` and `realloc` get the layout `alloc` did, so a block always goes back to
// a free list of its own class.
unsafe impl GlobalAlloc for FastAlloc {
    #[inline]
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if !is_small(layout.size(), layout.align()) {
            return System.alloc(layout);
        }
        let class = class_of(layout.size());
        CACHE.with(|cache| {
            let head = cache.free[class].get();
            if head.is_null() {
                return cache.carve(class);
            }
            // SAFETY: a free block holds the next free block's address in its first bytes.
            cache.free[class].set(*(head as *mut *mut u8));
            head
        })
    }

    #[inline]
    unsafe fn dealloc(&self, block: *mut u8, layout: Layout) {
        if !is_small(layout.size(), layout.align()) {
            return System.dealloc(block, layout);
        }
        let class = class_of(layout.size());
        CACHE.with(|cache| {
            // SAFETY: the block is at least 16 bytes and 16-aligned, and it's ours to overwrite.
            *(block as *mut *mut u8) = cache.free[class].get();
            cache.free[class].set(block);
        });
    }

    #[inline]
    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        if !is_small(layout.size(), layout.align()) {
            return System.alloc_zeroed(layout);
        }
        let block = self.alloc(layout);
        if !block.is_null() {
            ptr::write_bytes(block, 0, layout.size());
        }
        block
    }

    #[inline]
    unsafe fn realloc(&self, block: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        let old_small = is_small(layout.size(), layout.align());
        let new_small = is_small(new_size, layout.align());
        if !old_small && !new_small {
            return System.realloc(block, layout, new_size);
        }
        if old_small && new_small && class_of(layout.size()) == class_of(new_size) {
            return block;
        }
        let new_layout = Layout::from_size_align_unchecked(new_size, layout.align());
        let new_block = self.alloc(new_layout);
        if !new_block.is_null() {
            ptr::copy_nonoverlapping(block, new_block, layout.size().min(new_size));
            self.dealloc(block, layout);
        }
        new_block
    }
}

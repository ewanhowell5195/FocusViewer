use std::alloc::{GlobalAlloc, Layout, System};
use std::ffi::c_void;
use std::ptr::null_mut;
use windows::Win32::System::Memory::*;

const LARGE: usize = 64 << 10;
const PAGE: usize = 4 << 10;
const ROOM: usize = 8;

pub struct Pages;

#[global_allocator]
static PAGES: Pages = Pages;

fn large(layout: Layout) -> bool {
    layout.size() >= LARGE && layout.align() <= PAGE
}

fn take(size: usize, room: usize) -> *mut u8 {
    unsafe {
        let start = VirtualAlloc(None, size.saturating_mul(room), MEM_RESERVE, PAGE_READWRITE);
        if start.is_null() {
            return if room > 1 { take(size, 1) } else { null_mut() };
        }
        if VirtualAlloc(Some(start), size, MEM_COMMIT, PAGE_READWRITE).is_null() {
            let _ = VirtualFree(start, 0, MEM_RELEASE);
            return null_mut();
        }
        start as *mut u8
    }
}

unsafe fn resize(start: *mut u8, old: usize, new: usize) -> bool {
    let (old, new) = (old.next_multiple_of(PAGE), new.next_multiple_of(PAGE));
    unsafe {
        let end = start.add(old) as *const c_void;
        if new < old {
            return VirtualFree(start.add(new) as *mut c_void, old - new, MEM_DECOMMIT).is_ok();
        }
        let mut after = MEMORY_BASIC_INFORMATION::default();
        let fits = new == old || (VirtualQuery(Some(end), &mut after, size_of_val(&after)) > 0 && after.AllocationBase == start as *mut c_void && after.State == MEM_RESERVE && after.RegionSize >= new - old);
        fits && (new == old || !VirtualAlloc(Some(end), new - old, MEM_COMMIT, PAGE_READWRITE).is_null())
    }
}

unsafe impl GlobalAlloc for Pages {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if large(layout) { take(layout.size(), 1) } else { unsafe { System.alloc(layout) } }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        if large(layout) { take(layout.size(), 1) } else { unsafe { System.alloc_zeroed(layout) } }
    }

    unsafe fn dealloc(&self, start: *mut u8, layout: Layout) {
        if large(layout) {
            let _ = unsafe { VirtualFree(start as *mut c_void, 0, MEM_RELEASE) };
        } else {
            unsafe { System.dealloc(start, layout) }
        }
    }

    unsafe fn realloc(&self, start: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        unsafe {
            let next = Layout::from_size_align_unchecked(size, layout.align());
            match (large(layout), large(next)) {
                (false, false) => return System.realloc(start, layout, size),
                (true, true) if resize(start, layout.size(), size) => return start,
                _ => {}
            }
            let moved = if large(next) { take(size, ROOM) } else { System.alloc(next) };
            if !moved.is_null() {
                std::ptr::copy_nonoverlapping(start, moved, layout.size().min(size));
                self.dealloc(start, layout);
            }
            moved
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn committed(start: *const u8) -> usize {
        let mut found = MEMORY_BASIC_INFORMATION::default();
        unsafe { VirtualQuery(Some(start as *const c_void), &mut found, size_of_val(&found)) };
        if found.State == MEM_COMMIT { found.RegionSize } else { 0 }
    }

    #[test]
    fn growing_and_shrinking_keeps_what_was_written() {
        let mut list: Vec<u32> = Vec::new();
        for value in 0..3_000_000 {
            list.push(value);
        }
        for size in [2_000_000, 40_000, 17_000, 9_000, 5] {
            list.truncate(size);
            list.shrink_to_fit();
            assert!(list.len() == size && list.iter().copied().eq(0..size as u32), "{size}");
        }
        list.extend(5..500_000);
        assert!(list.iter().copied().eq(0..500_000));
        assert!(vec![0u8; 700_000].iter().all(|byte| *byte == 0));
    }

    #[test]
    fn large_lists_grow_in_place_and_go_back_to_windows() {
        let mut list = vec![1u8; LARGE];
        list.reserve_exact(LARGE);
        let start = list.as_ptr();
        assert_eq!(committed(start), LARGE * 2);
        list.reserve_exact(LARGE * 5);
        assert_eq!((list.as_ptr(), committed(start)), (start, LARGE * 6));
        list.push(2);
        list.shrink_to_fit();
        assert_eq!((list.as_ptr(), committed(start), list[LARGE]), (start, LARGE + PAGE, 2));
    }
}

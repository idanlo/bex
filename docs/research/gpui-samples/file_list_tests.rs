use super::*;
use gpui::{Modifiers, TestAppContext, VisualTestContext};

fn open(count: usize, cx: &mut TestAppContext) -> (gpui::Entity<FileList>, VisualTestContext) {
    cx.update(bind_keys);
    let (list, cx) = cx.add_window_view(|window, cx| {
        let list = FileList::new(sample_rows(count), cx);
        window.focus(&list.focus_handle, cx);
        list
    });
    cx.run_until_parked();
    (list, cx)
}

fn selected(list: &gpui::Entity<FileList>, cx: &VisualTestContext) -> Vec<usize> {
    list.read_with(cx, |list, _| {
        (0..list.rows.len())
            .filter(|ix| list.selected[*ix])
            .collect()
    })
}

#[gpui::test]
fn arrows_shift_and_ctrl_select_like_explorer(cx: &mut TestAppContext) {
    let (list, mut cx) = open(100_000, cx);
    cx.simulate_keystrokes("down");
    assert_eq!(selected(&list, &cx), [0]);
    cx.simulate_keystrokes("down shift-down shift-down");
    assert_eq!(selected(&list, &cx), [1, 2, 3]);
    cx.simulate_keystrokes("ctrl-down ctrl-down ctrl-space");
    assert_eq!(selected(&list, &cx), [1, 2, 3, 5]);
    cx.simulate_keystrokes("end");
    assert_eq!(selected(&list, &cx), [99_999]);
    cx.simulate_keystrokes("ctrl-a");
    assert_eq!(list.read_with(&cx, |list, _| list.selected_count), 100_000);
}

#[gpui::test]
fn end_scrolls_the_last_row_into_view(cx: &mut TestAppContext) {
    let (list, mut cx) = open(100_000, cx);
    cx.simulate_keystrokes("end");
    cx.run_until_parked_with_frame();
    let (bottom, viewport) = list.read_with(&cx, |list, _| {
        let state = list.scroll.0.borrow();
        (
            ROW_HEIGHT * list.rows.len() as f32 + state.base_handle.offset().y,
            state.base_handle.bounds().size.height,
        )
    });
    assert_eq!(bottom, viewport);
}

#[gpui::test]
fn typing_selects_by_prefix_and_repeats_cycle(cx: &mut TestAppContext) {
    let (list, mut cx) = open(9, cx);
    cx.simulate_keystrokes("s");
    assert_eq!(selected(&list, &cx), [2]);
    cx.simulate_keystrokes("s");
    assert_eq!(selected(&list, &cx), [5]);
}

#[gpui::test]
fn clicks_toggle_extend_and_collapse(cx: &mut TestAppContext) {
    let (list, mut cx) = open(1000, cx);
    let row = |ix: f32| point(px(50.), HEADER_HEIGHT + ROW_HEIGHT * (ix + 0.5));
    cx.simulate_click(row(2.), Modifiers::default());
    cx.simulate_click(row(4.), Modifiers::shift());
    assert_eq!(selected(&list, &cx), [2, 3, 4]);
    cx.simulate_click(row(8.), Modifiers::control());
    assert_eq!(selected(&list, &cx), [2, 3, 4, 8]);
    // A press on a selected row keeps the selection for a drag; the release collapses it.
    cx.simulate_mouse_down(row(3.), MouseButton::Left, Modifiers::default());
    assert_eq!(selected(&list, &cx), [2, 3, 4, 8]);
    cx.simulate_mouse_up(row(3.), MouseButton::Left, Modifiers::default());
    assert_eq!(selected(&list, &cx), [3]);
}

struct CountingAllocator;
static ALLOCATIONS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

// SAFETY: every call forwards to the system allocator unchanged.
unsafe impl std::alloc::GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: std::alloc::Layout) -> *mut u8 {
        ALLOCATIONS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        unsafe { std::alloc::System.alloc(layout) }
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: std::alloc::Layout) {
        unsafe { std::alloc::System.dealloc(ptr, layout) }
    }
}
#[global_allocator]
static ALLOCATOR: CountingAllocator = CountingAllocator;

/// Prints frame times. Run with `--release -- --nocapture --ignored`.
#[cfg(target_os = "macos")]
#[test]
#[ignore]
fn frame_cost() {
    let mut cx = TestAppContext::builder()
        .with_text_system(gpui_platform::current_text_system())
        .with_renderer_factory(gpui_platform::current_headless_renderer)
        .build();
    cx.update(bind_keys);
    for count in [1_000, 100_000, 500_000] {
        let window = cx
            .open_headless_window(gpui::size(px(1100.), px(1000.)), |window, cx| {
                let list = cx.new(|cx| FileList::new(sample_rows(count), cx));
                window.focus(&list.focus_handle(cx), cx);
                list
            })
            .unwrap();
        let list = window.entity(&cx).unwrap();
        for (name, step_height) in [("same rows", 0.), ("scrolling", 97.), ("page jumps", 5000.)] {
            let mut times = Vec::new();
            let mut allocations = 0;
            for step in 0..600 {
                cx.update_window(window.into(), |_, window, cx| {
                    list.update(cx, |list, cx| {
                        let handle = list.scroll.0.borrow().base_handle.clone();
                        let y = (step as f32 * step_height) % (count as f32 * 32. - 1000.);
                        handle.set_offset(point(px(0.), -px(y)));
                        cx.notify();
                    });
                    let before = ALLOCATIONS.load(std::sync::atomic::Ordering::Relaxed);
                    let start = Instant::now();
                    window.draw(cx).clear(cx);
                    times.push(start.elapsed());
                    allocations += ALLOCATIONS.load(std::sync::atomic::Ordering::Relaxed) - before;
                })
                .unwrap();
            }
            times.sort();
            println!(
                "{count:>7} rows, {name:<10}: median {:?}, p99 {:?}, max {:?}, {} allocations per frame",
                times[300],
                times[594],
                times[599],
                allocations / 600
            );
        }
        if count == 100_000 {
            let image = cx.capture_screenshot(window.into()).unwrap();
            let size = image.size();
            let mut pixels = image.into_bytes();
            pixels
                .chunks_exact_mut(4)
                .for_each(|pixel| pixel.swap(0, 2));
            image::RgbaImage::from_raw(size.width.into(), size.height.into(), pixels)
                .unwrap()
                .save(std::env::temp_dir().join("bex-file-list.png"))
                .unwrap();
            println!("{:?}", std::env::temp_dir().join("bex-file-list.png"));
        }
    }
}

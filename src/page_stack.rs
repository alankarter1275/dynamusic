//! Custom GTK4 page-transition widgets (`PageStack`, `CascadeBox`, `SlideItem`)
//! drawn in `snapshot()` like `IslandMorph` — designed to stay cheap under Cairo.
//!
//! - Slide & fade (default):
//!   - Old page: fades out `0..100ms`, moves `24px` (left on Forward, right on Back).
//!   - New page: starts at `60ms`, fades in over `180ms` (`60..240ms`), moves `32px`
//!     into place over `280ms` (`60..340ms`), `cubic-bezier(0.2, 0.55, 0.25, 1.0)`.
//!   - Unrelated cards: new page rises `12px` instead of sliding horizontally.
//! - Cascade (Forward into registered list pages):
//!   - Header slides in first (`0ms`), then rows fade in and rise `16px`,
//!     starting at `60ms`, `30ms` apart, `220ms` per row (first 6 staggered;
//!     remaining rows arrive with the 6th).
//!   - Never replays on list refresh, search typing, or Back.
//! - Only the active (incoming) page receives clicks and keyboard focus.
//! - Interrupting continues from the current position and opacity.
//! - `snap_to()` completes immediately with no animation.

use crate::island_morph::dynisland_bezier;
use gtk4::glib;
use gtk4::graphene;
use gtk4::prelude::*;
use gtk4::subclass::prelude::*;
use gtk4::{Orientation, SizeRequestMode, Snapshot, Widget};
use std::cell::{Cell, RefCell};
use std::rc::Rc;

const OLD_FADE_MS: f64 = 100.0;
const OLD_SLIDE_MS: f64 = 100.0;
const OLD_SLIDE_PX: f64 = 24.0;

pub(crate) const NEW_DELAY_MS: f64 = 60.0;
const NEW_FADE_MS: f64 = 180.0;
const NEW_SLIDE_MS: f64 = 280.0;
const NEW_SLIDE_PX: f64 = 32.0;
const UNRELATED_RISE_PX: f64 = 12.0;

const HEADER_SLIDE_PX: f64 = 24.0;
const HEADER_FADE_MS: f64 = 180.0;
const HEADER_SLIDE_MS: f64 = 240.0;

const ROW_RISE_PX: f64 = 16.0;
const ROW_STAGGER_MS: f64 = 30.0;
const ROW_DUR_MS: f64 = 220.0;
const MAX_STAGGER_ROWS: usize = 6;

#[inline]
fn lerp(a: f64, b: f64, t: f64) -> f64 {
    a + (b - a) * t
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PageDirection {
    Forward,
    Back,
    Unrelated,
}

// ============================================================================
// SlideItem — single-child snapshot transform wrapper (dx, dy, opacity)
// ============================================================================

#[derive(Clone, Copy)]
struct SlideItemState {
    dx: f64,
    dy: f64,
    opacity: f64,
    start_dx: f64,
    start_dy: f64,
    start_opacity: f64,
    delay_ms: f64,
    fade_ms: f64,
    move_ms: f64,
    animating: bool,
    start_us: i64,
    gen: u64,
}

impl Default for SlideItemState {
    fn default() -> Self {
        Self {
            dx: 0.0,
            dy: 0.0,
            opacity: 1.0,
            start_dx: 0.0,
            start_dy: 0.0,
            start_opacity: 1.0,
            delay_ms: 0.0,
            fade_ms: 1.0,
            move_ms: 1.0,
            animating: false,
            start_us: 0,
            gen: 0,
        }
    }
}

mod slide_item_imp {
    use super::*;

    #[derive(Default)]
    pub struct SlideItem {
        pub child: RefCell<Option<Widget>>,
        pub(super) state: Rc<RefCell<SlideItemState>>,
        pub tick_id: RefCell<Option<gtk4::TickCallbackId>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for SlideItem {
        const NAME: &'static str = "DynamusicSlideItem";
        type Type = super::SlideItem;
        type ParentType = Widget;
    }

    impl ObjectImpl for SlideItem {
        fn dispose(&self) {
            if let Some(id) = self.tick_id.borrow_mut().take() {
                id.remove();
            }
            if let Some(c) = self.child.borrow_mut().take() {
                c.unparent();
            }
        }
    }

    impl WidgetImpl for SlideItem {
        fn request_mode(&self) -> SizeRequestMode {
            self.child
                .borrow()
                .as_ref()
                .map(|c| c.request_mode())
                .unwrap_or(SizeRequestMode::ConstantSize)
        }

        fn measure(&self, orientation: Orientation, for_size: i32) -> (i32, i32, i32, i32) {
            if let Some(c) = self.child.borrow().as_ref() {
                if c.is_visible() {
                    return c.measure(orientation, for_size);
                }
            }
            (0, 0, -1, -1)
        }

        fn size_allocate(&self, width: i32, height: i32, baseline: i32) {
            if let Some(c) = self.child.borrow().as_ref() {
                if c.is_visible() {
                    c.size_allocate(&gtk4::Allocation::new(0, 0, width, height), baseline);
                }
            }
        }

        fn snapshot(&self, snapshot: &Snapshot) {
            let Some(c) = self.child.borrow().clone() else {
                return;
            };
            if !c.is_visible() {
                return;
            }
            let st = *self.state.borrow();
            if st.opacity <= 0.002 {
                return;
            }
            let moved = st.dx.abs() > 0.05 || st.dy.abs() > 0.05;
            let faded = st.opacity < 0.998;
            if moved {
                snapshot.save();
                snapshot.translate(&graphene::Point::new(st.dx as f32, st.dy as f32));
            }
            if faded {
                snapshot.push_opacity(st.opacity.clamp(0.0, 1.0));
            }
            self.obj().snapshot_child(&c, snapshot);
            if faded {
                snapshot.pop();
            }
            if moved {
                snapshot.restore();
            }
        }
    }
}

glib::wrapper! {
    pub struct SlideItem(ObjectSubclass<slide_item_imp::SlideItem>)
        @extends Widget,
        @implements gtk4::Accessible, gtk4::Buildable, gtk4::ConstraintTarget;
}

impl SlideItem {
    pub fn new(child: &impl IsA<Widget>) -> Self {
        let obj: Self = glib::Object::new();
        let w = child.clone().upcast::<Widget>();
        w.set_parent(&obj);
        *obj.imp().child.borrow_mut() = Some(w);
        obj
    }

    pub fn play(&self, from_dx: f64, from_dy: f64, from_opacity: f64, delay_ms: f64, fade_ms: f64, move_ms: f64) {
        let imp = self.imp();
        if let Some(id) = imp.tick_id.borrow_mut().take() {
            id.remove();
        }
        {
            let mut st = imp.state.borrow_mut();
            st.gen = st.gen.wrapping_add(1);
            st.start_dx = from_dx;
            st.start_dy = from_dy;
            st.start_opacity = from_opacity;
            st.dx = from_dx;
            st.dy = from_dy;
            st.opacity = from_opacity;
            st.delay_ms = delay_ms;
            st.fade_ms = fade_ms.max(1.0);
            st.move_ms = move_ms.max(1.0);
            st.start_us = 0;
            st.animating = true;
        }
        self.queue_draw();
        self.start_tick();
    }

    pub fn settle_now(&self) {
        let imp = self.imp();
        if let Some(id) = imp.tick_id.borrow_mut().take() {
            id.remove();
        }
        let mut st = imp.state.borrow_mut();
        st.gen = st.gen.wrapping_add(1);
        st.animating = false;
        st.dx = 0.0;
        st.dy = 0.0;
        st.opacity = 1.0;
        drop(st);
        self.queue_draw();
    }

    /// Gently finish to rest over `dur_ms` from the current transform (used when
    /// interrupting a cascade with Back so the header/footer don't snap).
    pub fn settle_over(&self, dur_ms: f64) {
        let st = *self.imp().state.borrow();
        if !st.animating && st.dx.abs() <= 0.05 && st.dy.abs() <= 0.05 && st.opacity >= 0.998 {
            return;
        }
        self.play(st.dx, st.dy, st.opacity, 0.0, dur_ms, dur_ms);
    }

    fn start_tick(&self) {
        let imp = self.imp();
        let state = imp.state.clone();
        let gen = state.borrow().gen;
        let weak_self = self.downgrade();
        let id = self.add_tick_callback(move |w, clock| {
            let now_us = clock.frame_time();
            let mut st = state.borrow_mut();
            if st.gen != gen || !st.animating {
                return glib::ControlFlow::Break;
            }
            if st.start_us == 0 {
                st.start_us = now_us;
            }
            let elapsed_ms = ((now_us - st.start_us) as f64) / 1000.0;
            let local = (elapsed_ms - st.delay_ms).max(0.0);
            let fade_t = (local / st.fade_ms).clamp(0.0, 1.0);
            let move_t = (local / st.move_ms).clamp(0.0, 1.0);
            let fade_e = dynisland_bezier(fade_t);
            let move_e = dynisland_bezier(move_t);
            st.opacity = lerp(st.start_opacity, 1.0, fade_e);
            st.dx = lerp(st.start_dx, 0.0, move_e);
            st.dy = lerp(st.start_dy, 0.0, move_e);
            let done = local >= st.fade_ms.max(st.move_ms);
            if done {
                st.animating = false;
                st.dx = 0.0;
                st.dy = 0.0;
                st.opacity = 1.0;
            }
            drop(st);
            w.queue_draw();
            if done {
                if let Some(me) = weak_self.upgrade() {
                    me.imp().tick_id.borrow_mut().take();
                }
                glib::ControlFlow::Break
            } else {
                glib::ControlFlow::Continue
            }
        });
        *imp.tick_id.borrow_mut() = Some(id);
    }
}

// ============================================================================
// CascadeBox — vertical list container that staggers its first 6 rows
// ============================================================================

struct CascadeState {
    animating: bool,
    start_us: i64,
    delay_ms: f64,
    elapsed_ms: f64,
    gen: u64,
}

impl Default for CascadeState {
    fn default() -> Self {
        Self {
            animating: false,
            start_us: 0,
            delay_ms: 0.0,
            elapsed_ms: 0.0,
            gen: 0,
        }
    }
}

mod cascade_box_imp {
    use super::*;

    pub struct CascadeBox {
        pub spacing: Cell<i32>,
        pub orientation: Cell<Orientation>,
        pub homogeneous: Cell<bool>,
        pub(super) state: Rc<RefCell<CascadeState>>,
        pub tick_id: RefCell<Option<gtk4::TickCallbackId>>,
    }

    impl Default for CascadeBox {
        fn default() -> Self {
            Self {
                spacing: Cell::new(8),
                orientation: Cell::new(Orientation::Vertical),
                homogeneous: Cell::new(false),
                state: Rc::new(RefCell::new(CascadeState::default())),
                tick_id: RefCell::new(None),
            }
        }
    }

    #[glib::object_subclass]
    impl ObjectSubclass for CascadeBox {
        const NAME: &'static str = "DynamusicCascadeBox";
        type Type = super::CascadeBox;
        type ParentType = Widget;
    }

    impl ObjectImpl for CascadeBox {
        fn dispose(&self) {
            if let Some(id) = self.tick_id.borrow_mut().take() {
                id.remove();
            }
            while let Some(c) = self.obj().first_child() {
                c.unparent();
            }
        }
    }

    impl WidgetImpl for CascadeBox {
        fn request_mode(&self) -> SizeRequestMode {
            if self.orientation.get() == Orientation::Horizontal {
                SizeRequestMode::ConstantSize
            } else {
                SizeRequestMode::HeightForWidth
            }
        }

        fn measure(&self, orientation: Orientation, for_size: i32) -> (i32, i32, i32, i32) {
            let spacing = self.spacing.get();
            let my_orient = self.orientation.get();
            let homo = self.homogeneous.get();
            let mut min_acc = 0_i32;
            let mut nat_acc = 0_i32;
            let mut min_max = 0_i32;
            let mut nat_max = 0_i32;
            let mut count = 0_i32;
            let mut next = self.obj().first_child();
            while let Some(child) = next {
                if child.is_visible() {
                    let (cmin, cnat, _, _) = child.measure(orientation, for_size);
                    if orientation == my_orient {
                        if count > 0 {
                            min_acc += spacing;
                            nat_acc += spacing;
                        }
                        min_acc += cmin;
                        nat_acc += cnat;
                        min_max = min_max.max(cmin);
                        nat_max = nat_max.max(cnat);
                    } else {
                        min_acc = min_acc.max(cmin);
                        nat_acc = nat_acc.max(cnat);
                    }
                    count += 1;
                }
                next = child.next_sibling();
            }
            if orientation == my_orient && homo && count > 0 {
                let gaps = spacing * (count - 1);
                (min_max * count + gaps, nat_max * count + gaps, -1, -1)
            } else {
                (min_acc, nat_acc, -1, -1)
            }
        }

        fn size_allocate(&self, width: i32, height: i32, baseline: i32) {
            let spacing = self.spacing.get();
            if self.orientation.get() == Orientation::Horizontal {
                let homo = self.homogeneous.get();
                let mut children = Vec::new();
                let mut next = self.obj().first_child();
                while let Some(c) = next {
                    if c.is_visible() {
                        children.push(c.clone());
                    }
                    next = c.next_sibling();
                }
                if children.is_empty() {
                    return;
                }
                let n = children.len() as i32;
                let gaps = spacing * (n - 1);
                if homo {
                    let avail = (width - gaps).max(0);
                    let base_w = avail / n;
                    let rem = avail % n;
                    let mut x = 0_i32;
                    for (i, child) in children.iter().enumerate() {
                        let cw = base_w + if (i as i32) < rem { 1 } else { 0 };
                        child.size_allocate(&gtk4::Allocation::new(x, 0, cw, height), baseline);
                        x += cw + spacing;
                    }
                } else {
                    let mut x = 0_i32;
                    for child in &children {
                        let (cmin, cnat, _, _) = child.measure(Orientation::Horizontal, height);
                        let cw = cnat.max(cmin);
                        child.size_allocate(&gtk4::Allocation::new(x, 0, cw, height), baseline);
                        x += cw + spacing;
                    }
                }
                return;
            }
            let mut y = 0_i32;
            let mut next = self.obj().first_child();
            while let Some(child) = next {
                if child.is_visible() {
                    let (cmin, cnat, _, _) = child.measure(Orientation::Vertical, width);
                    let ch = cnat.max(cmin);
                    child.size_allocate(&gtk4::Allocation::new(0, y, width, ch), baseline);
                    y += ch + spacing;
                }
                next = child.next_sibling();
            }
        }

        fn snapshot(&self, snapshot: &Snapshot) {
            let st = self.state.borrow();
            let animating = st.animating;
            let elapsed_ms = st.elapsed_ms;
            let base_delay = st.delay_ms;
            drop(st);

            let mut idx = 0_usize;
            let mut next = self.obj().first_child();
            while let Some(child) = next {
                if child.is_visible() {
                    if !animating {
                        self.obj().snapshot_child(&child, snapshot);
                    } else {
                        let slot = idx.min(MAX_STAGGER_ROWS - 1);
                        let row_start = base_delay + slot as f64 * ROW_STAGGER_MS;
                        let local = elapsed_ms - row_start;
                        if local > 0.0 {
                            let t = (local / ROW_DUR_MS).clamp(0.0, 1.0);
                            let e = dynisland_bezier(t);
                            let alpha = e;
                            let dy = ROW_RISE_PX * (1.0 - e);
                            if alpha > 0.002 {
                                let moved = dy.abs() > 0.05;
                                let faded = alpha < 0.998;
                                if moved {
                                    snapshot.save();
                                    snapshot.translate(&graphene::Point::new(0.0, dy as f32));
                                }
                                if faded {
                                    snapshot.push_opacity(alpha);
                                }
                                self.obj().snapshot_child(&child, snapshot);
                                if faded {
                                    snapshot.pop();
                                }
                                if moved {
                                    snapshot.restore();
                                }
                            }
                        }
                        idx += 1;
                    }
                }
                next = child.next_sibling();
            }
        }
    }
}

glib::wrapper! {
    pub struct CascadeBox(ObjectSubclass<cascade_box_imp::CascadeBox>)
        @extends Widget,
        @implements gtk4::Accessible, gtk4::Buildable, gtk4::ConstraintTarget;
}

impl CascadeBox {
    pub fn new(spacing: i32) -> Self {
        let obj: Self = glib::Object::new();
        obj.imp().spacing.set(spacing);
        obj.set_hexpand(true);
        obj
    }

    pub fn new_horizontal(spacing: i32, homogeneous: bool) -> Self {
        let obj: Self = glib::Object::new();
        obj.imp().spacing.set(spacing);
        obj.imp().orientation.set(Orientation::Horizontal);
        obj.imp().homogeneous.set(homogeneous);
        obj
    }

    pub fn append(&self, child: &impl IsA<Widget>) {
        let w = child.clone().upcast::<Widget>();
        w.set_parent(self);
        self.queue_resize();
    }

    pub fn remove_all(&self) {
        while let Some(c) = self.first_child() {
            c.unparent();
        }
        self.queue_resize();
    }

    /// Trigger a one-shot stagger of the first 6 visible rows.
    /// Clicks continue to hit each row immediately at its final allocated position.
    pub fn trigger_cascade(&self, delay_ms: f64) {
        let imp = self.imp();
        if let Some(id) = imp.tick_id.borrow_mut().take() {
            id.remove();
        }
        let mut count = 0_usize;
        let mut next = self.first_child();
        while let Some(c) = next {
            if c.is_visible() {
                count += 1;
            }
            next = c.next_sibling();
        }
        if count == 0 {
            return;
        }
        {
            let mut st = imp.state.borrow_mut();
            st.gen = st.gen.wrapping_add(1);
            st.animating = true;
            st.start_us = 0;
            st.delay_ms = delay_ms;
            st.elapsed_ms = 0.0;
        }
        self.queue_draw();
        let state = imp.state.clone();
        let gen = state.borrow().gen;
        let total_ms =
            delay_ms + (MAX_STAGGER_ROWS.min(count).saturating_sub(1) as f64) * ROW_STAGGER_MS + ROW_DUR_MS;
        let weak_self = self.downgrade();
        let id = self.add_tick_callback(move |w, clock| {
            let now_us = clock.frame_time();
            let mut st = state.borrow_mut();
            if st.gen != gen || !st.animating {
                return glib::ControlFlow::Break;
            }
            if st.start_us == 0 {
                st.start_us = now_us;
            }
            let elapsed_ms = ((now_us - st.start_us) as f64) / 1000.0;
            st.elapsed_ms = elapsed_ms;
            let done = elapsed_ms >= total_ms;
            if done {
                st.animating = false;
                st.elapsed_ms = total_ms;
            }
            drop(st);
            w.queue_draw();
            if done {
                if let Some(me) = weak_self.upgrade() {
                    me.imp().tick_id.borrow_mut().take();
                }
                glib::ControlFlow::Break
            } else {
                glib::ControlFlow::Continue
            }
        });
        *imp.tick_id.borrow_mut() = Some(id);
    }

    pub fn cancel_cascade(&self) {
        let imp = self.imp();
        if let Some(id) = imp.tick_id.borrow_mut().take() {
            id.remove();
        }
        let mut st = imp.state.borrow_mut();
        st.gen = st.gen.wrapping_add(1);
        st.animating = false;
        st.elapsed_ms = 0.0;
        drop(st);
        self.queue_draw();
    }
}

// ============================================================================
// PageStack — custom multi-page container with Slide & Fade + Cascade hooks
// ============================================================================

struct CascadeHook {
    header: Option<SlideItem>,
    list: CascadeBox,
    footer: Option<SlideItem>,
    has_rows: Rc<dyn Fn() -> bool>,
}

struct PageEntry {
    name: String,
    widget: Widget,
    depth: i32,
    cascade: Option<CascadeHook>,
    // Current animated visual state (kept per page so interruptions continue cleanly).
    dx: f64,
    dy: f64,
    opacity: f64,
    // Active tween parameters when participating in a transition.
    role: PageRole,
    start_dx: f64,
    start_dy: f64,
    start_opacity: f64,
    target_dx: f64,
    target_dy: f64,
    target_opacity: f64,
    delay_ms: f64,
    fade_ms: f64,
    move_ms: f64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PageRole {
    Hidden,
    Visible,
    Outgoing,
    Incoming,
    IncomingCascadeHost,
}

#[derive(Default)]
struct StackState {
    pages: Vec<PageEntry>,
    active_idx: Option<usize>,
    animating: bool,
    start_us: i64,
    total_ms: f64,
    anim_gen: u64,
}

pub type PageChangeCb = Rc<dyn Fn(&str, Option<PageDirection>, bool)>;

mod page_stack_imp {
    use super::*;

    #[derive(Default)]
    pub struct PageStack {
        pub(super) state: Rc<RefCell<StackState>>,
        pub(super) tick_id: RefCell<Option<gtk4::TickCallbackId>>,
        pub(super) on_change: RefCell<Option<PageChangeCb>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for PageStack {
        const NAME: &'static str = "DynamusicPageStack";
        type Type = super::PageStack;
        type ParentType = Widget;
    }

    impl ObjectImpl for PageStack {
        fn dispose(&self) {
            if let Some(id) = self.tick_id.borrow_mut().take() {
                id.remove();
            }
            let pages: Vec<PageEntry> = std::mem::take(&mut self.state.borrow_mut().pages);
            for p in pages {
                p.widget.unparent();
            }
        }
    }

    impl WidgetImpl for PageStack {
        fn request_mode(&self) -> SizeRequestMode {
            SizeRequestMode::HeightForWidth
        }

        fn measure(&self, orientation: Orientation, for_size: i32) -> (i32, i32, i32, i32) {
            let st = self.state.borrow();
            let Some(idx) = st.active_idx else {
                return (0, 0, -1, -1);
            };
            let w = st.pages[idx].widget.clone();
            drop(st);
            w.measure(orientation, for_size)
        }

        fn size_allocate(&self, width: i32, height: i32, baseline: i32) {
            let to_alloc: Vec<Widget> = {
                let st = self.state.borrow();
                st.pages
                    .iter()
                    .filter(|p| p.role != PageRole::Hidden)
                    .map(|p| p.widget.clone())
                    .collect()
            };
            for w in to_alloc {
                let ph = if w.valign() == gtk4::Align::Start {
                    let (_, req_h) = w.size_request();
                    if req_h > 0 {
                        req_h.min(height)
                    } else {
                        height
                    }
                } else {
                    height
                };
                w.size_allocate(&gtk4::Allocation::new(0, 0, width, ph), baseline);
            }
        }

        fn snapshot(&self, snapshot: &Snapshot) {
            // Draw Outgoing underneath, Incoming on top.
            let draw_list: Vec<(Widget, f64, f64, f64)> = {
                let st = self.state.borrow();
                let mut v = Vec::with_capacity(2);
                for p in &st.pages {
                    if p.role == PageRole::Outgoing && p.opacity > 0.002 {
                        v.push((p.widget.clone(), p.dx, p.dy, p.opacity));
                    }
                }
                for p in &st.pages {
                    if matches!(
                        p.role,
                        PageRole::Visible | PageRole::Incoming | PageRole::IncomingCascadeHost
                    ) && p.opacity > 0.002
                    {
                        v.push((p.widget.clone(), p.dx, p.dy, p.opacity));
                    }
                }
                v
            };

            let w = self.obj().width() as f32;
            let h = self.obj().height() as f32;
            if draw_list.len() > 1 && w > 0.0 && h > 0.0 {
                snapshot.push_clip(&graphene::Rect::new(0.0, 0.0, w, h));
            }
            for (child, dx, dy, opacity) in &draw_list {
                let moved = dx.abs() > 0.05 || dy.abs() > 0.05;
                let faded = *opacity < 0.998;
                if moved {
                    snapshot.save();
                    snapshot.translate(&graphene::Point::new(*dx as f32, *dy as f32));
                }
                if faded {
                    snapshot.push_opacity(opacity.clamp(0.0, 1.0));
                }
                self.obj().snapshot_child(child, snapshot);
                if faded {
                    snapshot.pop();
                }
                if moved {
                    snapshot.restore();
                }
            }
            if draw_list.len() > 1 && w > 0.0 && h > 0.0 {
                snapshot.pop();
            }
        }
    }
}

glib::wrapper! {
    pub struct PageStack(ObjectSubclass<page_stack_imp::PageStack>)
        @extends Widget,
        @implements gtk4::Accessible, gtk4::Buildable, gtk4::ConstraintTarget;
}

impl Default for PageStack {
    fn default() -> Self {
        Self::new()
    }
}

impl PageStack {
    pub fn new() -> Self {
        let obj: Self = glib::Object::new();
        obj.set_hexpand(true);
        obj.set_vexpand(true);
        obj
    }

    pub fn add_named(&self, widget: &impl IsA<Widget>, name: &str, depth: i32) {
        let w = widget.clone().upcast::<Widget>();
        w.set_parent(self);
        w.set_child_visible(false);
        w.set_can_target(false);
        w.set_can_focus(false);
        let mut st = self.imp().state.borrow_mut();
        st.pages.push(PageEntry {
            name: name.to_string(),
            widget: w,
            depth,
            cascade: None,
            dx: 0.0,
            dy: 0.0,
            opacity: 0.0,
            role: PageRole::Hidden,
            start_dx: 0.0,
            start_dy: 0.0,
            start_opacity: 0.0,
            target_dx: 0.0,
            target_dy: 0.0,
            target_opacity: 0.0,
            delay_ms: 0.0,
            fade_ms: 1.0,
            move_ms: 1.0,
        });
    }

    /// Register a Cascade hook for a list page. Plays only on Forward transitions.
    pub fn register_cascade(
        &self,
        name: &str,
        header: SlideItem,
        list: CascadeBox,
        footer: Option<SlideItem>,
        has_rows: impl Fn() -> bool + 'static,
    ) {
        self.register_cascade_opt(name, Some(header), list, footer, has_rows);
    }

    pub fn register_cascade_opt(
        &self,
        name: &str,
        header: Option<SlideItem>,
        list: CascadeBox,
        footer: Option<SlideItem>,
        has_rows: impl Fn() -> bool + 'static,
    ) {
        let mut st = self.imp().state.borrow_mut();
        if let Some(p) = st.pages.iter_mut().find(|p| p.name == name) {
            p.cascade = Some(CascadeHook {
                header,
                list,
                footer,
                has_rows: Rc::new(has_rows),
            });
        }
    }

    pub fn has_child(&self, name: &str) -> bool {
        self.imp().state.borrow().pages.iter().any(|p| p.name == name)
    }

    /// Callback invoked whenever the visible page changes:
    /// `(page_name, direction, was_instant)`.
    pub fn set_on_change<F: Fn(&str, Option<PageDirection>, bool) + 'static>(&self, cb: F) {
        *self.imp().on_change.borrow_mut() = Some(Rc::new(cb));
    }

    pub fn visible_child_name(&self) -> Option<String> {
        let st = self.imp().state.borrow();
        st.active_idx.map(|i| st.pages[i].name.clone())
    }

    pub fn snap_to(&self, name: &str) {
        let imp = self.imp();
        if let Some(id) = imp.tick_id.borrow_mut().take() {
            id.remove();
        }
        let changed = {
            let mut st = imp.state.borrow_mut();
            let Some(next_idx) = st.pages.iter().position(|p| p.name == name) else {
                return;
            };
            let prev_idx = st.active_idx;
            st.anim_gen = st.anim_gen.wrapping_add(1);
            st.animating = false;
            st.active_idx = Some(next_idx);
            for (i, p) in st.pages.iter_mut().enumerate() {
                if let Some(ch) = p.cascade.as_ref() {
                    if let Some(h) = ch.header.as_ref() {
                        h.settle_now();
                    }
                    if let Some(f) = ch.footer.as_ref() {
                        f.settle_now();
                    }
                    ch.list.cancel_cascade();
                }
                if i == next_idx {
                    p.role = PageRole::Visible;
                    p.dx = 0.0;
                    p.dy = 0.0;
                    p.opacity = 1.0;
                    p.widget.set_child_visible(true);
                    p.widget.set_can_target(true);
                    p.widget.set_can_focus(true);
                } else {
                    p.role = PageRole::Hidden;
                    p.dx = 0.0;
                    p.dy = 0.0;
                    p.opacity = 0.0;
                    p.widget.set_child_visible(false);
                    p.widget.set_can_target(false);
                    p.widget.set_can_focus(false);
                }
            }
            prev_idx != Some(next_idx)
        };
        self.queue_resize();
        self.queue_draw();
        if changed {
            if let Some(cb) = imp.on_change.borrow().as_ref() {
                cb(name, None, true);
            }
        }
    }

    pub fn set_visible_child_name(&self, name: &str) {
        self.transition_to(name, None);
    }

    pub fn transition_to(&self, name: &str, explicit_dir: Option<PageDirection>) {
        let imp = self.imp();
        let (dir, cascade_trigger) = {
            let mut st = imp.state.borrow_mut();
            let Some(next_idx) = st.pages.iter().position(|p| p.name == name) else {
                return;
            };
            let Some(prev_idx) = st.active_idx else {
                drop(st);
                self.snap_to(name);
                return;
            };
            if prev_idx == next_idx {
                return;
            }
            let dir = explicit_dir.unwrap_or_else(|| {
                let d_prev = st.pages[prev_idx].depth;
                let d_next = st.pages[next_idx].depth;
                if d_next > d_prev {
                    PageDirection::Forward
                } else if d_next < d_prev {
                    PageDirection::Back
                } else {
                    PageDirection::Unrelated
                }
            });

            if let Some(id) = imp.tick_id.borrow_mut().take() {
                id.remove();
            }
            st.anim_gen = st.anim_gen.wrapping_add(1);
            st.animating = true;
            st.start_us = 0;
            st.active_idx = Some(next_idx);

            let use_cascade =
                dir == PageDirection::Forward && st.pages[next_idx].cascade.is_some();

            // Clean up any third page that might still have been lingering,
            // and prepare outgoing / incoming from their CURRENT visual state.
            let mut cascade_start: Option<(Option<SlideItem>, CascadeBox, Option<SlideItem>, bool)> =
                None;
            for (i, p) in st.pages.iter_mut().enumerate() {
                if i == prev_idx {
                    // If we're leaving a page whose internal cascade was active,
                    // smoothly settle its header/footer over OLD_FADE_MS and let PageStack fade it out.
                    if let Some(ch) = p.cascade.as_ref() {
                        if let Some(h) = ch.header.as_ref() {
                            h.settle_over(OLD_FADE_MS);
                        }
                        if let Some(f) = ch.footer.as_ref() {
                            f.settle_over(OLD_FADE_MS);
                        }
                        ch.list.cancel_cascade();
                    }
                    let (start_dx, start_dy, start_op) = if p.role == PageRole::Hidden {
                        (0.0, 0.0, 1.0)
                    } else {
                        (p.dx, p.dy, p.opacity)
                    };
                    p.role = PageRole::Outgoing;
                    p.start_dx = start_dx;
                    p.start_dy = start_dy;
                    p.start_opacity = start_op;
                    p.dx = start_dx;
                    p.dy = start_dy;
                    p.opacity = start_op;
                    p.target_dx = match dir {
                        PageDirection::Forward => -OLD_SLIDE_PX,
                        PageDirection::Back => OLD_SLIDE_PX,
                        PageDirection::Unrelated => 0.0,
                    };
                    p.target_dy = 0.0;
                    p.target_opacity = 0.0;
                    p.delay_ms = 0.0;
                    p.fade_ms = OLD_FADE_MS;
                    p.move_ms = OLD_SLIDE_MS;
                    p.widget.set_child_visible(true);
                    p.widget.set_can_target(false);
                    p.widget.set_can_focus(false);
                } else if i == next_idx {
                    let was_hidden = p.role == PageRole::Hidden;
                    if use_cascade {
                        p.role = PageRole::IncomingCascadeHost;
                        p.start_dx = 0.0;
                        p.start_dy = 0.0;
                        p.start_opacity = 1.0;
                        p.dx = 0.0;
                        p.dy = 0.0;
                        p.opacity = 1.0;
                        p.target_dx = 0.0;
                        p.target_dy = 0.0;
                        p.target_opacity = 1.0;
                        p.delay_ms = 0.0;
                        p.fade_ms = 1.0;
                        p.move_ms = 1.0;
                        if let Some(ch) = p.cascade.as_ref() {
                            let has_rows = (ch.has_rows)();
                            cascade_start = Some((
                                ch.header.clone(),
                                ch.list.clone(),
                                ch.footer.clone(),
                                has_rows,
                            ));
                        }
                    } else {
                        if let Some(ch) = p.cascade.as_ref() {
                            if let Some(h) = ch.header.as_ref() {
                                h.settle_now();
                            }
                            if let Some(f) = ch.footer.as_ref() {
                                f.settle_now();
                            }
                            ch.list.cancel_cascade();
                        }
                        let (def_dx, def_dy) = match dir {
                            PageDirection::Forward => (NEW_SLIDE_PX, 0.0),
                            PageDirection::Back => (-NEW_SLIDE_PX, 0.0),
                            PageDirection::Unrelated => (0.0, UNRELATED_RISE_PX),
                        };
                        let (start_dx, start_dy, start_op) = if was_hidden {
                            (def_dx, def_dy, 0.0)
                        } else {
                            (p.dx, p.dy, p.opacity)
                        };
                        p.role = PageRole::Incoming;
                        p.start_dx = start_dx;
                        p.start_dy = start_dy;
                        p.start_opacity = start_op;
                        p.dx = start_dx;
                        p.dy = start_dy;
                        p.opacity = start_op;
                        p.target_dx = 0.0;
                        p.target_dy = 0.0;
                        p.target_opacity = 1.0;
                        p.delay_ms = if was_hidden { NEW_DELAY_MS } else { 0.0 };
                        p.fade_ms = NEW_FADE_MS;
                        p.move_ms = NEW_SLIDE_MS;
                    }
                    p.widget.set_child_visible(true);
                    p.widget.set_can_target(true);
                    p.widget.set_can_focus(true);
                } else {
                    if let Some(ch) = p.cascade.as_ref() {
                        if let Some(h) = ch.header.as_ref() {
                            h.settle_now();
                        }
                        if let Some(f) = ch.footer.as_ref() {
                            f.settle_now();
                        }
                        ch.list.cancel_cascade();
                    }
                    p.role = PageRole::Hidden;
                    p.dx = 0.0;
                    p.dy = 0.0;
                    p.opacity = 0.0;
                    p.widget.set_child_visible(false);
                    p.widget.set_can_target(false);
                    p.widget.set_can_focus(false);
                }
            }

            st.total_ms = if use_cascade {
                OLD_FADE_MS.max(HEADER_SLIDE_MS)
            } else {
                let next_p = &st.pages[next_idx];
                OLD_FADE_MS.max(next_p.delay_ms + next_p.move_ms.max(next_p.fade_ms))
            };
            (dir, cascade_start)
        };

        if let Some((header, list, footer, has_rows)) = cascade_trigger {
            if let Some(h) = header {
                h.play(HEADER_SLIDE_PX, 0.0, 0.0, 0.0, HEADER_FADE_MS, HEADER_SLIDE_MS);
            }
            if let Some(f) = footer {
                f.play(HEADER_SLIDE_PX, 0.0, 0.0, 0.0, HEADER_FADE_MS, HEADER_SLIDE_MS);
            }
            if has_rows {
                list.trigger_cascade(NEW_DELAY_MS);
            }
        }

        self.queue_resize();
        self.queue_draw();
        self.start_tick();

        if let Some(cb) = imp.on_change.borrow().as_ref() {
            cb(name, Some(dir), false);
        }
    }

    fn start_tick(&self) {
        let imp = self.imp();
        let state = imp.state.clone();
        let gen = state.borrow().anim_gen;
        let weak_self = self.downgrade();
        let id = self.add_tick_callback(move |w, clock| {
            let now_us = clock.frame_time();
            let mut finished = false;
            {
                let mut st = state.borrow_mut();
                if st.anim_gen != gen || !st.animating {
                    return glib::ControlFlow::Break;
                }
                if st.start_us == 0 {
                    st.start_us = now_us;
                }
                let elapsed_ms = ((now_us - st.start_us) as f64) / 1000.0;
                for p in &mut st.pages {
                    match p.role {
                        PageRole::Outgoing | PageRole::Incoming => {
                            let local = (elapsed_ms - p.delay_ms).max(0.0);
                            let ft = (local / p.fade_ms).clamp(0.0, 1.0);
                            let mt = (local / p.move_ms).clamp(0.0, 1.0);
                            let fe = dynisland_bezier(ft);
                            let me = dynisland_bezier(mt);
                            p.opacity = lerp(p.start_opacity, p.target_opacity, fe);
                            p.dx = lerp(p.start_dx, p.target_dx, me);
                            p.dy = lerp(p.start_dy, p.target_dy, me);
                        }
                        PageRole::IncomingCascadeHost | PageRole::Visible | PageRole::Hidden => {}
                    }
                }
                if elapsed_ms >= st.total_ms {
                    finished = true;
                    st.animating = false;
                    let active = st.active_idx;
                    for (i, p) in st.pages.iter_mut().enumerate() {
                        if Some(i) == active {
                            p.role = PageRole::Visible;
                            p.dx = 0.0;
                            p.dy = 0.0;
                            p.opacity = 1.0;
                            p.widget.set_child_visible(true);
                            p.widget.set_can_target(true);
                            p.widget.set_can_focus(true);
                        } else {
                            p.role = PageRole::Hidden;
                            p.dx = 0.0;
                            p.dy = 0.0;
                            p.opacity = 0.0;
                            p.widget.set_child_visible(false);
                            p.widget.set_can_target(false);
                            p.widget.set_can_focus(false);
                        }
                    }
                }
            }
            w.queue_draw();
            if finished {
                w.queue_allocate();
                if let Some(me) = weak_self.upgrade() {
                    me.imp().tick_id.borrow_mut().take();
                }
                glib::ControlFlow::Break
            } else {
                glib::ControlFlow::Continue
            }
        });
        *imp.tick_id.borrow_mut() = Some(id);
    }
}

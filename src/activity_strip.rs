//! Custom GTK4 container widget (`ActivityStrip`) for live activities in the
//! collapsed idle pill.
//!
//! Replaces nested `GtkRevealer`s with one continuous float model:
//! - Every activity has `focus` (`0.0` = `30px` circle, `1.0` = capsule up to
//!   `200px`) and `presence` (`0.0` = closed, `1.0` = open).
//! - Everything—capsule width, `9px` overlap between inactive circles, gap next
//!   to the active capsule, text fade-in (`focus > 0.45`), and total strip
//!   width—is driven from those floats over `350ms` with
//!   `cubic-bezier(0.2, 0.55, 0.25, 1.0)` (no bounce).
//! - Nearest-to-middle items are drawn on top, each with a `2px` ring in the
//!   island background color so overlaps separate cleanly.
//! - When the parent card is open (pill hidden), state updates snap immediately
//!   so closing a card straight after hitting Play lands on the exact final
//!   layout and album-art spot on frame 1.

use crate::island_pill::LiveActivity;
use gtk4::gdk;
use gtk4::glib;
use gtk4::graphene;
use gtk4::gsk;
use gtk4::prelude::*;
use gtk4::subclass::prelude::*;
use gtk4::{Orientation, SizeRequestMode, Snapshot, Widget};
use std::cell::{Cell, RefCell};
use std::rc::Rc;

pub const CIRCLE_D: f64 = 30.0;
const MAX_CAPSULE_W: f64 = 200.0;
const OVERLAP_GAP: f64 = -9.0;
const ACTIVE_GAP: f64 = 6.0;
const RING_W: f64 = 2.0;
const TRAILING_PAD: f64 = 8.0;
const ANIM_MS: f64 = 350.0;
const TEXT_FADE_START: f64 = 0.45;
const TEXT_FADE_END: f64 = 0.85;
const SWIPE_PX_PER_STEP: f64 = 85.0;
const OVERSCROLL_MAX_PX: f64 = 12.0;

#[inline]
fn lerp(a: f64, b: f64, t: f64) -> f64 {
    a + (b - a) * t
}

#[inline]
fn dynisland_bezier(t: f64) -> f64 {
    let u = t.clamp(0.0, 1.0);
    if u <= 0.0 || u >= 1.0 {
        return u;
    }
    let (x1, y1, x2, y2) = (0.2_f64, 0.55_f64, 0.25_f64, 1.0_f64);
    let mut lo = 0.0_f64;
    let mut hi = 1.0_f64;
    for _ in 0..16 {
        let s = 0.5 * (lo + hi);
        let inv = 1.0 - s;
        let bx = 3.0 * inv * inv * s * x1 + 3.0 * inv * s * s * x2 + s * s * s;
        if bx < u {
            lo = s;
        } else {
            hi = s;
        }
    }
    let s = 0.5 * (lo + hi);
    let inv = 1.0 - s;
    3.0 * inv * inv * s * y1 + 3.0 * inv * s * s * y2 + s * s * s
}

#[inline]
fn even_ceil_i32(v: f64) -> i32 {
    if v <= 0.5 {
        return 0;
    }
    let n = v.ceil() as i32;
    (n + 1) & !1
}

fn measure_widget_nat_w(w: &Widget) -> f64 {
    let (min_w, nat_w, _, _) = w.measure(Orientation::Horizontal, CIRCLE_D as i32);
    min_w.max(nat_w).max(0) as f64
}

#[derive(Clone)]
pub struct StripItemSpec {
    pub act: LiveActivity,
    pub icon: Widget,
    pub detail: Widget,
    pub right_pad: f64,
    pub detail_gap: f64,
    pub icon_size: f64,
    pub bg_color: Rc<dyn Fn() -> gdk::RGBA>,
}

struct StripItem {
    act: LiveActivity,
    icon: Widget,
    detail: Widget,
    right_pad: f64,
    detail_gap: f64,
    icon_size: f64,
    bg_color: Rc<dyn Fn() -> gdk::RGBA>,
    /// True while this item is part of the logical active order (not exiting).
    logical: bool,
    start_focus: f64,
    cur_focus: f64,
    target_focus: f64,
    start_presence: f64,
    cur_presence: f64,
    target_presence: f64,
    /// Full capsule width (clamped to `30.0..=200.0`).
    full_w: f64,
    /// Computed layout values for current frame.
    x: f64,
    drawn_w: f64,
    text_alpha: f64,
    z_rank: usize,
}

impl StripItem {
    fn from_spec(spec: StripItemSpec) -> Self {
        Self {
            act: spec.act,
            icon: spec.icon,
            detail: spec.detail,
            right_pad: spec.right_pad,
            detail_gap: spec.detail_gap,
            icon_size: spec.icon_size,
            bg_color: spec.bg_color,
            logical: false,
            start_focus: 0.0,
            cur_focus: 0.0,
            target_focus: 0.0,
            start_presence: 0.0,
            cur_presence: 0.0,
            target_presence: 0.0,
            full_w: CIRCLE_D,
            x: 0.0,
            drawn_w: 0.0,
            text_alpha: 0.0,
            z_rank: 0,
        }
    }

    fn refresh_full_w(&mut self) {
        let detail_w = measure_widget_nat_w(&self.detail);
        let raw = if detail_w <= 0.5 {
            CIRCLE_D
        } else {
            CIRCLE_D + self.detail_gap + detail_w + self.right_pad
        };
        self.full_w = raw.clamp(CIRCLE_D, MAX_CAPSULE_W);
    }
}

#[derive(Default)]
struct StripState {
    items: Vec<StripItem>,
    total_w: f64,
    animating: bool,
    dragging: bool,
    drag_raw: f64,
    start_overscroll: f64,
    overscroll_px: f64,
    anim_gen: u64,
    focused_act: Option<LiveActivity>,
}

impl StripState {
    fn recompute_layout(&mut self) {
        let n = self.items.len();
        if n == 0 {
            self.total_w = 0.0;
            return;
        }
        // Determine focus center index for z-order (nearest to middle drawn on top).
        let center_idx = self
            .focused_act
            .and_then(|fa| self.items.iter().position(|it| it.act == fa))
            .or_else(|| {
                self.items
                    .iter()
                    .enumerate()
                    .max_by(|a, b| a.1.cur_focus.total_cmp(&b.1.cur_focus))
                    .map(|(i, _)| i)
            })
            .unwrap_or(0);

        let mut cursor = 0.0_f64;
        let mut prev_idx: Option<usize> = None;
        let mut max_presence = 0.0_f64;

        for i in 0..n {
            let p = self.items[i].cur_presence.clamp(0.0, 1.0);
            let f = self.items[i].cur_focus.clamp(0.0, 1.0);
            if p <= 0.002 {
                self.items[i].drawn_w = 0.0;
                self.items[i].x = cursor;
                self.items[i].text_alpha = 0.0;
                self.items[i].z_rank = usize::MAX;
                continue;
            }
            max_presence = max_presence.max(p);
            if let Some(pi) = prev_idx {
                let pf = self.items[pi].cur_focus.clamp(0.0, 1.0);
                let pp = self.items[pi].cur_presence.clamp(0.0, 1.0);
                let gap = lerp(OVERLAP_GAP, ACTIVE_GAP, pf.max(f)) * pp.min(p);
                cursor += gap;
            }
            let drawn_w = lerp(CIRCLE_D, self.items[i].full_w, f) * p;
            self.items[i].x = cursor + self.overscroll_px;
            self.items[i].drawn_w = drawn_w;
            let tf = ((f - TEXT_FADE_START) / (TEXT_FADE_END - TEXT_FADE_START)).clamp(0.0, 1.0);
            self.items[i].text_alpha = tf * p;
            self.items[i].z_rank = i.abs_diff(center_idx);
            cursor += drawn_w;
            prev_idx = Some(i);
        }

        let raw_total = (cursor + TRAILING_PAD * max_presence).max(0.0);
        self.total_w = if max_presence <= 0.002 {
            0.0
        } else {
            raw_total
        };
    }

    fn hit_test(&self, x: f64, y: f64, height: f64) -> Option<LiveActivity> {
        let top = (height - CIRCLE_D) * 0.5;
        if y < top - 4.0 || y > top + CIRCLE_D + 4.0 {
            return None;
        }
        // Check topmost (smallest z_rank) first so overlapping circles hit what's visually on top.
        let mut order: Vec<usize> = (0..self.items.len())
            .filter(|&i| self.items[i].logical && self.items[i].drawn_w > 4.0)
            .collect();
        order.sort_by_key(|&i| self.items[i].z_rank);
        for i in order {
            let it = &self.items[i];
            if x >= it.x && x <= it.x + it.drawn_w {
                return Some(it.act);
            }
        }
        None
    }
}

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct ActivityStrip {
        pub(super) state: Rc<RefCell<StripState>>,
        pub(super) tick_id: RefCell<Option<gtk4::TickCallbackId>>,
        pub(super) on_bounds_change: RefCell<Option<Rc<dyn Fn()>>>,
        pub(super) last_reported_w: Cell<i32>,
        pub(super) last_alloc_w: Cell<i32>,
        pub(super) pending_sync: Cell<bool>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for ActivityStrip {
        const NAME: &'static str = "DynamusicActivityStrip";
        type Type = super::ActivityStrip;
        type ParentType = Widget;
    }

    impl ObjectImpl for ActivityStrip {
        fn dispose(&self) {
            if let Some(id) = self.tick_id.borrow_mut().take() {
                id.remove();
            }
            let mut st = self.state.borrow_mut();
            for it in st.items.drain(..) {
                it.icon.unparent();
                it.detail.unparent();
            }
        }
    }

    impl WidgetImpl for ActivityStrip {
        fn request_mode(&self) -> SizeRequestMode {
            SizeRequestMode::ConstantSize
        }

        fn measure(&self, orientation: Orientation, _for_size: i32) -> (i32, i32, i32, i32) {
            match orientation {
                Orientation::Horizontal => {
                    let w = even_ceil_i32(self.state.borrow().total_w);
                    (w, w, -1, -1)
                }
                Orientation::Vertical => {
                    let h = if self.state.borrow().total_w > 0.5 {
                        (CIRCLE_D + RING_W * 2.0) as i32
                    } else {
                        0
                    };
                    (h, h, -1, -1)
                }
                _ => (0, 0, -1, -1),
            }
        }

        fn size_allocate(&self, _width: i32, height: i32, _baseline: i32) {
            let cy = height as f64 * 0.5;
            let st = self.state.borrow();
            for it in &st.items {
                if it.drawn_w <= 0.5 || it.cur_presence <= 0.002 {
                    continue;
                }
                let icon_sz = it.icon_size.min(CIRCLE_D);
                let icon_x = it.x + (CIRCLE_D - icon_sz) * 0.5;
                let icon_y = cy - icon_sz * 0.5;
                let icon_alloc = gtk4::Allocation::new(
                    icon_x.round() as i32,
                    icon_y.round() as i32,
                    icon_sz.round().max(1.0) as i32,
                    icon_sz.round().max(1.0) as i32,
                );
                it.icon.size_allocate(&icon_alloc, -1);

                let avail_detail_w =
                    (it.full_w - CIRCLE_D - it.detail_gap - it.right_pad).max(0.0);
                if avail_detail_w >= 1.0 {
                    let dx = it.x + CIRCLE_D + it.detail_gap;
                    let dy = cy - CIRCLE_D * 0.5;
                    let detail_alloc = gtk4::Allocation::new(
                        dx.round() as i32,
                        dy.round() as i32,
                        avail_detail_w.floor().max(1.0) as i32,
                        CIRCLE_D as i32,
                    );
                    it.detail.size_allocate(&detail_alloc, -1);
                }
            }
        }

        fn snapshot(&self, snapshot: &Snapshot) {
            let obj = self.obj();
            let h = obj.height() as f32;
            if h <= 0.5 {
                return;
            }
            let st = self.state.borrow();
            if st.items.is_empty() || st.total_w <= 0.5 {
                return;
            }

            let pal = crate::theme::active_palette();
            let ring_rgba = gdk::RGBA::new(
                pal.island.0 as f32,
                pal.island.1 as f32,
                pal.island.2 as f32,
                1.0,
            );
            let cy = h * 0.5;
            let top = cy - (CIRCLE_D as f32 * 0.5);

            // Draw farthest-from-focus first so circles nearer the middle sit on top.
            let mut order: Vec<usize> = (0..st.items.len())
                .filter(|&i| st.items[i].drawn_w > 0.5 && st.items[i].cur_presence > 0.005)
                .collect();
            order.sort_by(|&a, &b| st.items[b].z_rank.cmp(&st.items[a].z_rank));

            for i in order {
                let it = &st.items[i];
                let x = it.x as f32;
                let w = it.drawn_w as f32;
                let cap_h = CIRCLE_D as f32;
                let r = (w * 0.5).min(cap_h * 0.5);

                // 2px ring in `@island` color so overlapping circles separate cleanly.
                let pres = it.cur_presence.clamp(0.0, 1.0);
                let ring_rect = graphene::Rect::new(
                    x - RING_W as f32,
                    top - RING_W as f32,
                    w + (RING_W * 2.0) as f32,
                    cap_h + (RING_W * 2.0) as f32,
                );
                let ring_round = gsk::RoundedRect::from_rect(ring_rect, r + RING_W as f32);
                snapshot.push_rounded_clip(&ring_round);
                snapshot.push_opacity(pres);
                snapshot.append_color(&ring_rgba, &ring_rect);
                snapshot.pop();
                snapshot.pop();

                // Capsule/circle fill + icon + detail clipped to rounded capsule.
                let cap_rect = graphene::Rect::new(x, top, w, cap_h);
                let cap_round = gsk::RoundedRect::from_rect(cap_rect, r);
                let bg = (it.bg_color)();
                snapshot.push_rounded_clip(&cap_round);
                snapshot.push_opacity(pres);
                snapshot.append_color(&bg, &cap_rect);
                if it.icon.is_visible() {
                    obj.snapshot_child(&it.icon, snapshot);
                }
                snapshot.pop();
                if it.text_alpha > 0.01 && it.detail.is_visible() {
                    snapshot.push_opacity(it.text_alpha);
                    obj.snapshot_child(&it.detail, snapshot);
                    snapshot.pop();
                }
                snapshot.pop();
            }
        }
    }
}

glib::wrapper! {
    pub struct ActivityStrip(ObjectSubclass<imp::ActivityStrip>)
        @extends Widget,
        @implements gtk4::Accessible, gtk4::Buildable, gtk4::ConstraintTarget;
}

impl ActivityStrip {
    pub fn new() -> Self {
        let obj: Self = glib::Object::new();
        obj.set_valign(gtk4::Align::Center);
        obj.set_halign(gtk4::Align::Start);
        obj.set_overflow(gtk4::Overflow::Visible);
        obj
    }

    pub fn set_on_bounds_change(&self, cb: impl Fn() + 'static) {
        *self.imp().on_bounds_change.borrow_mut() = Some(Rc::new(cb));
    }

    pub fn sync_items(&self, specs: &[StripItemSpec], front: Option<LiveActivity>, animate: bool) {
        let imp = self.imp();
        if let Some(id) = imp.tick_id.borrow_mut().take() {
            id.remove();
        }

        let mut needs_anim = false;
        {
            let mut st = imp.state.borrow_mut();
            st.focused_act = front;
            let prev_items = std::mem::take(&mut st.items);

            // Partition into kept/new logical items in the exact requested order,
            // plus any exiting items kept at their last physical position until faded out.
            let mut existing_map: Vec<StripItem> = prev_items;

            if !animate {
                // Drop exiting items immediately and unparent any no longer in `specs`.
                let mut surviving = Vec::new();
                for it in existing_map {
                    if specs.iter().any(|s| s.act == it.act) {
                        surviving.push(it);
                    } else {
                        it.icon.unparent();
                        it.detail.unparent();
                    }
                }
                existing_map = surviving;
            }

            // Build `next_items` keeping exiting items right in their original physical slot
            // so closing a middle item shrinks in place instead of jumping to the end.
            let mut next_items: Vec<StripItem> = Vec::with_capacity(existing_map.len() + specs.len());
            let mut exit_inserts: Vec<(usize, StripItem)> = Vec::new();
            for (old_idx, it) in existing_map.iter().enumerate() {
                if !specs.iter().any(|s| s.act == it.act) && animate && it.cur_presence > 0.005 {
                    exit_inserts.push((old_idx, StripItem {
                        act: it.act,
                        icon: it.icon.clone(),
                        detail: it.detail.clone(),
                        right_pad: it.right_pad,
                        detail_gap: it.detail_gap,
                        icon_size: it.icon_size,
                        bg_color: it.bg_color.clone(),
                        logical: false,
                        start_focus: it.cur_focus,
                        cur_focus: it.cur_focus,
                        target_focus: 0.0,
                        start_presence: it.cur_presence,
                        cur_presence: it.cur_presence,
                        target_presence: 0.0,
                        full_w: it.full_w,
                        x: it.x,
                        drawn_w: it.drawn_w,
                        text_alpha: it.text_alpha,
                        z_rank: it.z_rank,
                    }));
                }
            }

            // Insert logical items in exact order from `specs`.
            for spec in specs {
                let target_f = if front == Some(spec.act) { 1.0 } else { 0.0 };
                if let Some(pos) = existing_map.iter().position(|it| it.act == spec.act) {
                    let mut it = existing_map.remove(pos);
                    it.logical = true;
                    it.refresh_full_w();
                    if animate {
                        it.start_focus = it.cur_focus;
                        it.target_focus = target_f;
                        it.start_presence = it.cur_presence;
                        it.target_presence = 1.0;
                        if (it.cur_focus - target_f).abs() > 1e-3
                            || (it.cur_presence - 1.0).abs() > 1e-3
                        {
                            needs_anim = true;
                        }
                    } else {
                        it.start_focus = target_f;
                        it.cur_focus = target_f;
                        it.target_focus = target_f;
                        it.start_presence = 1.0;
                        it.cur_presence = 1.0;
                        it.target_presence = 1.0;
                    }
                    next_items.push(it);
                } else {
                    let mut it = StripItem::from_spec(spec.clone());
                    it.icon.set_parent(self);
                    it.detail.set_parent(self);
                    it.icon.set_visible(true);
                    it.detail.set_visible(true);
                    it.logical = true;
                    it.refresh_full_w();
                    if animate {
                        it.start_focus = 0.0;
                        it.cur_focus = 0.0;
                        it.target_focus = target_f;
                        it.start_presence = 0.0;
                        it.cur_presence = 0.0;
                        it.target_presence = 1.0;
                        needs_anim = true;
                    } else {
                        it.start_focus = target_f;
                        it.cur_focus = target_f;
                        it.target_focus = target_f;
                        it.start_presence = 1.0;
                        it.cur_presence = 1.0;
                        it.target_presence = 1.0;
                    }
                    next_items.push(it);
                }
            }

            // Unparent any exiting items that won't animate out; re-insert animated ones at old_idx.
            for it in existing_map {
                if !exit_inserts.iter().any(|(_, e)| e.act == it.act) {
                    it.icon.unparent();
                    it.detail.unparent();
                }
            }
            for (old_idx, ex) in exit_inserts {
                let at = old_idx.min(next_items.len());
                next_items.insert(at, ex);
                needs_anim = true;
            }

            st.items = next_items;
            st.overscroll_px = 0.0;
            st.start_overscroll = 0.0;
            st.dragging = false;
            st.recompute_layout();
            st.animating = needs_anim;
            st.anim_gen = st.anim_gen.wrapping_add(1);
        }

        let new_w = even_ceil_i32(imp.state.borrow().total_w);
        imp.last_alloc_w.set(new_w);
        self.notify_width_if_changed();
        self.queue_resize();
        self.queue_draw();

        if needs_anim {
            self.start_tick();
        }
    }

    pub fn logical_count(&self) -> usize {
        self.imp().state.borrow().items.iter().filter(|it| it.logical).count()
    }

    pub fn is_dragging(&self) -> bool {
        self.imp().state.borrow().dragging
    }

    pub fn logical_order(&self) -> Vec<LiveActivity> {
        self.imp()
            .state
            .borrow()
            .items
            .iter()
            .filter(|it| it.logical)
            .map(|it| it.act)
            .collect()
    }

    pub fn mark_pending_sync(&self) {
        self.imp().pending_sync.set(true);
    }

    pub fn take_pending_sync(&self) -> bool {
        self.imp().pending_sync.replace(false)
    }

    /// Re-measure every active capsule width without interrupting an active drag.
    pub fn refresh_all_widths(&self) {
        let imp = self.imp();
        let (changed, resize_needed) = {
            let mut st = imp.state.borrow_mut();
            let mut any_diff = false;
            for it in &mut st.items {
                if !it.logical {
                    continue;
                }
                let prev = it.full_w;
                it.refresh_full_w();
                if (it.full_w - prev).abs() > 0.5 {
                    any_diff = true;
                }
            }
            if any_diff {
                st.recompute_layout();
                let new_even = even_ceil_i32(st.total_w);
                let resize = imp.last_alloc_w.get() != new_even;
                if resize {
                    imp.last_alloc_w.set(new_even);
                }
                (true, resize)
            } else {
                (false, false)
            }
        };
        if changed {
            if resize_needed {
                self.queue_resize();
            } else {
                self.queue_allocate();
            }
            self.queue_draw();
        }
    }

    pub fn begin_drag(&self) {
        let imp = self.imp();
        let logical_indices: Vec<usize> = imp
            .state
            .borrow()
            .items
            .iter()
            .enumerate()
            .filter(|(_, it)| it.logical)
            .map(|(i, _)| i)
            .collect();
        if logical_indices.len() <= 1 {
            return;
        }
        if let Some(id) = imp.tick_id.borrow_mut().take() {
            id.remove();
        }
        let mut st = imp.state.borrow_mut();
        st.anim_gen = st.anim_gen.wrapping_add(1);
        st.animating = false;
        st.dragging = true;
        // Derive starting continuous position from current focused item (or highest focus).
        let cur_pos = st
            .focused_act
            .and_then(|fa| logical_indices.iter().position(|&idx| st.items[idx].act == fa))
            .unwrap_or(0) as f64;
        st.drag_raw = cur_pos;
        st.overscroll_px = 0.0;
        st.start_overscroll = 0.0;
    }

    pub fn update_drag(&self, dx_px: f64) {
        let imp = self.imp();
        let mut resize_needed = false;
        {
            let mut st = imp.state.borrow_mut();
            if !st.dragging {
                drop(st);
                self.begin_drag();
                st = imp.state.borrow_mut();
            }
            let logical_indices: Vec<usize> = st
                .items
                .iter()
                .enumerate()
                .filter(|(_, it)| it.logical)
                .map(|(i, _)| i)
                .collect();
            let n = logical_indices.len();
            if n <= 1 {
                return;
            }
            let max_idx = (n - 1) as f64;
            st.drag_raw = (st.drag_raw + dx_px / SWIPE_PX_PER_STEP).clamp(-1.5, max_idx + 1.5);
            let clamped = st.drag_raw.clamp(0.0, max_idx);

            // Soft elastic resistance past either end (gives slightly, springs back on release).
            let raw_over = if st.drag_raw < 0.0 {
                -st.drag_raw // positive -> pull contents RIGHT
            } else if st.drag_raw > max_idx {
                max_idx - st.drag_raw // negative -> pull contents LEFT
            } else {
                0.0
            };
            st.overscroll_px = if raw_over.abs() > 1e-4 {
                let sign = raw_over.signum();
                let mag = raw_over.abs();
                sign * OVERSCROLL_MAX_PX * (mag / (0.8 + mag))
            } else {
                0.0
            };

            // Drive every item's focus directly from continuous finger position.
            let mut nearest_i = 0usize;
            let mut best_f = -1.0f64;
            for (li, &idx) in logical_indices.iter().enumerate() {
                let f = (1.0 - (clamped - li as f64).abs()).clamp(0.0, 1.0);
                st.items[idx].cur_focus = f;
                st.items[idx].start_focus = f;
                st.items[idx].cur_presence = 1.0;
                st.items[idx].start_presence = 1.0;
                if f > best_f {
                    best_f = f;
                    nearest_i = idx;
                }
            }
            st.focused_act = Some(st.items[nearest_i].act);
            st.recompute_layout();

            let new_even = even_ceil_i32(st.total_w);
            if imp.last_alloc_w.get() != new_even {
                imp.last_alloc_w.set(new_even);
                resize_needed = true;
            }
        }
        if resize_needed {
            self.queue_resize();
        } else {
            self.queue_allocate();
        }
        self.queue_draw();
    }

    pub fn end_drag(&self) -> Option<LiveActivity> {
        let imp = self.imp();
        let settled_act;
        {
            let mut st = imp.state.borrow_mut();
            if !st.dragging {
                return None;
            }
            st.dragging = false;
            let logical_indices: Vec<usize> = st
                .items
                .iter()
                .enumerate()
                .filter(|(_, it)| it.logical)
                .map(|(i, _)| i)
                .collect();
            if logical_indices.is_empty() {
                return None;
            }
            let max_idx = (logical_indices.len() - 1) as f64;
            let target_li = st.drag_raw.round().clamp(0.0, max_idx) as usize;
            let target_act = st.items[logical_indices[target_li]].act;
            settled_act = Some(target_act);
            st.focused_act = settled_act;
            st.start_overscroll = st.overscroll_px;

            for it in &mut st.items {
                if it.logical {
                    it.start_focus = it.cur_focus;
                    it.target_focus = if it.act == target_act { 1.0 } else { 0.0 };
                    it.start_presence = it.cur_presence;
                    it.target_presence = 1.0;
                }
            }
            st.animating = true;
            st.anim_gen = st.anim_gen.wrapping_add(1);
        }
        self.start_tick();
        settled_act
    }

    /// Refresh measured capsule widths (e.g. when a song title changes) without
    /// altering focus order.
    pub fn refresh_widths(&self, act: LiveActivity) {
        let changed = {
            let mut st = self.imp().state.borrow_mut();
            if let Some(it) = st.items.iter_mut().find(|it| it.act == act) {
                let prev = it.full_w;
                it.refresh_full_w();
                let diff = (it.full_w - prev).abs() > 0.5;
                if diff {
                    st.recompute_layout();
                }
                diff
            } else {
                false
            }
        };
        if changed {
            self.notify_width_if_changed();
            self.queue_resize();
            self.queue_draw();
        }
    }

    pub fn hit_activity(&self, x: f64, y: f64) -> Option<LiveActivity> {
        self.imp()
            .state
            .borrow()
            .hit_test(x, y, self.height() as f64)
    }

    pub fn is_child_of_activity(&self, w: &Widget, act: LiveActivity) -> bool {
        let st = self.imp().state.borrow();
        let Some(it) = st.items.iter().find(|it| it.act == act && it.logical) else {
            return false;
        };
        *w == it.icon || w.is_ancestor(&it.icon) || *w == it.detail || w.is_ancestor(&it.detail)
    }

    pub fn is_child_of_any_side(&self, w: &Widget) -> bool {
        let st = self.imp().state.borrow();
        for it in &st.items {
            if !it.logical || Some(it.act) == st.focused_act {
                continue;
            }
            if *w == it.icon || w.is_ancestor(&it.icon) || *w == it.detail || w.is_ancestor(&it.detail)
            {
                return true;
            }
        }
        false
    }

    fn notify_width_if_changed(&self) {
        let w = even_ceil_i32(self.imp().state.borrow().total_w);
        if self.imp().last_reported_w.replace(w) != w {
            if let Some(cb) = self.imp().on_bounds_change.borrow().clone() {
                cb();
            }
        }
    }

    fn start_tick(&self) {
        let imp = self.imp();
        let token = imp.state.borrow().anim_gen;
        let state_r = imp.state.clone();
        let first_us = Cell::new(None::<i64>);
        let id = self.add_tick_callback(move |w, clock| {
            let Some(this) = w.downcast_ref::<ActivityStrip>() else {
                return glib::ControlFlow::Break;
            };
            if state_r.borrow().anim_gen != token {
                return glib::ControlFlow::Break;
            }
            let now_us = clock.frame_time();
            let start_us = match first_us.get() {
                Some(s) => s,
                None => {
                    first_us.set(Some(now_us));
                    now_us
                }
            };
            let elapsed_ms = ((now_us - start_us) as f64 / 1000.0).max(0.0);
            let raw_t = (elapsed_ms / ANIM_MS).clamp(0.0, 1.0);
            let eased = dynisland_bezier(raw_t);
            let done = raw_t >= 1.0;

            let mut to_unparent: Vec<(Widget, Widget)> = Vec::new();
            let mut need_resize = false;
            {
                let mut st = state_r.borrow_mut();
                for it in &mut st.items {
                    it.cur_focus = lerp(it.start_focus, it.target_focus, eased);
                    it.cur_presence = lerp(it.start_presence, it.target_presence, eased);
                }
                st.overscroll_px = lerp(st.start_overscroll, 0.0, eased);
                if done {
                    st.animating = false;
                    st.overscroll_px = 0.0;
                    st.start_overscroll = 0.0;
                    let mut i = 0;
                    while i < st.items.len() {
                        if !st.items[i].logical && st.items[i].target_presence <= 0.001 {
                            let rem = st.items.remove(i);
                            to_unparent.push((rem.icon, rem.detail));
                        } else {
                            st.items[i].cur_focus = st.items[i].target_focus;
                            st.items[i].start_focus = st.items[i].target_focus;
                            st.items[i].cur_presence = st.items[i].target_presence;
                            st.items[i].start_presence = st.items[i].target_presence;
                            i += 1;
                        }
                    }
                }
                st.recompute_layout();
                let new_even = even_ceil_i32(st.total_w);
                if done || this.imp().last_alloc_w.get() != new_even {
                    this.imp().last_alloc_w.set(new_even);
                    need_resize = true;
                }
            }
            for (icon, detail) in to_unparent {
                icon.unparent();
                detail.unparent();
            }

            if need_resize {
                this.queue_resize();
            } else {
                this.queue_allocate();
            }
            this.queue_draw();

            if done {
                this.notify_width_if_changed();
                *this.imp().tick_id.borrow_mut() = None;
                return glib::ControlFlow::Break;
            }
            glib::ControlFlow::Continue
        });
        *imp.tick_id.borrow_mut() = Some(id);
    }
}

impl Default for ActivityStrip {
    fn default() -> Self {
        Self::new()
    }
}

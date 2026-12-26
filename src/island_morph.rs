//! Custom GTK4 container widget (`IslandMorph`) that smoothly morphs between
//! the compact `pill` and expanded `card` in a single rounded container.
//!
//! Designed specifically to stay fast under Cairo (Intel UHD 605):
//! - Solid rounded fill via `snapshot.push_rounded_clip` + `append_color`
//!   (no animated `box-shadow` or blur).
//! - `measure()` reports the animated `(cur_w, cur_h)` during a transition and
//!   delegates directly to the active child at rest.
//! - `size_allocate()` gives each child its FULL target size centered at the
//!   top, so card contents never reflow while morphing.
//! - `add_tick_callback` drives progress from the CURRENT animated size so
//!   rapid open/close clicks interrupt cleanly mid-flight.
//! - Old content fades out in the first third (`0.0..0.333`); new content fades
//!   in across the remaining two thirds (`0.333..1.0`).
//! - Logs click-to-first-frame latency and every frame duration to stderr so
//!   any blank gap or frame hitch is visible immediately.

use gtk4::gdk;
use gtk4::glib;
use gtk4::graphene;
use gtk4::gsk;
use gtk4::prelude::*;
use gtk4::subclass::prelude::*;
use gtk4::{Orientation, SizeRequestMode, Snapshot, Widget};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Instant;

const OPEN_DURATION_MS: f64 = 280.0;
const CLOSE_DURATION_MS: f64 = 220.0;
const PILL_RADIUS: f32 = 22.0;
const CARD_RADIUS: f32 = 36.0;
const FADE_SPLIT: f64 = 1.0 / 3.0;

#[inline]
fn lerp(a: f64, b: f64, t: f64) -> f64 {
    a + (b - a) * t
}

#[inline]
fn ease_out_cubic(t: f64) -> f64 {
    let inv = 1.0 - t.clamp(0.0, 1.0);
    1.0 - inv * inv * inv
}

fn measure_child(child: &Widget) -> (f64, f64) {
    let (min_w, nat_w, _, _) = child.measure(Orientation::Horizontal, -1);
    let w = min_w.max(nat_w).max(1);
    let (min_h, nat_h, _, _) = child.measure(Orientation::Vertical, w);
    let h = min_h.max(nat_h).max(1);
    (w as f64, h as f64)
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct MorphState {
    target_expanded: bool,
    animating: bool,
    progress: f64,
    start_w: f64,
    start_h: f64,
    start_r: f64,
    target_w: f64,
    target_h: f64,
    target_r: f64,
    cur_w: f64,
    cur_h: f64,
    cur_r: f64,
    duration_ms: f64,
    /// Opacity multipliers for snapshot drawing.
    pill_alpha: f64,
    card_alpha: f64,
    anim_gen: u64,
    needs_target_refresh: bool,
}

impl Default for MorphState {
    fn default() -> Self {
        Self {
            target_expanded: false,
            animating: false,
            progress: 1.0,
            start_w: 200.0,
            start_h: 44.0,
            start_r: PILL_RADIUS as f64,
            target_w: 200.0,
            target_h: 44.0,
            target_r: PILL_RADIUS as f64,
            cur_w: 200.0,
            cur_h: 44.0,
            cur_r: PILL_RADIUS as f64,
            duration_ms: OPEN_DURATION_MS,
            pill_alpha: 1.0,
            card_alpha: 0.0,
            anim_gen: 0,
            needs_target_refresh: false,
        }
    }
}

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct IslandMorph {
        pub pill: RefCell<Option<Widget>>,
        pub card: RefCell<Option<Widget>>,
        pub(super) state: Rc<RefCell<MorphState>>,
        pub on_finish: RefCell<Option<Rc<dyn Fn(bool)>>>,
        pub tick_id: RefCell<Option<gtk4::TickCallbackId>>,
        pub last_click: Cell<Option<Instant>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for IslandMorph {
        const NAME: &'static str = "DynamusicIslandMorph";
        type Type = super::IslandMorph;
        type ParentType = Widget;
    }

    impl ObjectImpl for IslandMorph {
        fn dispose(&self) {
            if let Some(id) = self.tick_id.borrow_mut().take() {
                id.remove();
            }
            if let Some(pill) = self.pill.borrow_mut().take() {
                pill.unparent();
            }
            if let Some(card) = self.card.borrow_mut().take() {
                card.unparent();
            }
        }
    }

    impl WidgetImpl for IslandMorph {
        fn request_mode(&self) -> SizeRequestMode {
            SizeRequestMode::ConstantSize
        }

        fn measure(&self, orientation: Orientation, for_size: i32) -> (i32, i32, i32, i32) {
            let st = *self.state.borrow();
            if st.animating {
                let dim = match orientation {
                    Orientation::Horizontal => st.cur_w.ceil().max(1.0) as i32,
                    Orientation::Vertical => st.cur_h.ceil().max(1.0) as i32,
                    _ => 1,
                };
                return (dim, dim, -1, -1);
            }
            let active = if st.target_expanded {
                self.card.borrow().clone()
            } else {
                self.pill.borrow().clone()
            };
            if let Some(child) = active {
                if child.is_visible() {
                    return child.measure(orientation, for_size);
                }
            }
            let fallback = if orientation == Orientation::Vertical {
                44
            } else {
                1
            };
            (fallback, fallback, -1, -1)
        }

        fn size_allocate(&self, width: i32, _height: i32, _baseline: i32) {
            let t0 = Instant::now();
            let st = *self.state.borrow();
            let alloc_pill = st.animating || !st.target_expanded;
            let alloc_card = st.animating || st.target_expanded;
            for (want, child_opt) in [
                (alloc_pill, &*self.pill.borrow()),
                (alloc_card, &*self.card.borrow()),
            ] {
                if !want {
                    continue;
                }
                let Some(child) = child_opt else {
                    continue;
                };
                if !child.is_visible() {
                    continue;
                }
                let (cw, ch) = measure_child(child);
                let cw_i = cw.ceil() as i32;
                let ch_i = ch.ceil() as i32;
                let x = (width - cw_i) / 2;
                let alloc = gtk4::Allocation::new(x, 0, cw_i, ch_i);
                child.size_allocate(&alloc, -1);
            }
            if st.animating {
                eprintln!("[morph]   size_allocate({width}): {:.2}ms", t0.elapsed().as_secs_f64() * 1000.0);
            }
        }

        fn snapshot(&self, snapshot: &Snapshot) {
            let t0 = Instant::now();
            let obj = self.obj();
            let w = obj.width() as f32;
            let h = obj.height() as f32;
            if w <= 0.5 || h <= 0.5 {
                return;
            }
            let st = *self.state.borrow();
            let r = (st.cur_r as f32).min(w * 0.5).min(h * 0.5).max(0.0);
            let rect = graphene::Rect::new(0.0, 0.0, w, h);
            let rounded = gsk::RoundedRect::from_rect(rect, r);

            let pal = crate::theme::active_palette();
            let bg = gdk::RGBA::new(pal.island.0 as f32, pal.island.1 as f32, pal.island.2 as f32, 1.0);

            snapshot.push_rounded_clip(&rounded);
            snapshot.append_color(&bg, &rect);

            if let Some(pill) = self.pill.borrow().as_ref() {
                if pill.is_visible() && st.pill_alpha > 0.005 {
                    if st.pill_alpha < 0.995 {
                        snapshot.push_opacity(st.pill_alpha);
                        obj.snapshot_child(pill, snapshot);
                        snapshot.pop();
                    } else {
                        obj.snapshot_child(pill, snapshot);
                    }
                }
            }

            if let Some(card) = self.card.borrow().as_ref() {
                if card.is_visible() && st.card_alpha > 0.005 {
                    if st.card_alpha < 0.995 {
                        snapshot.push_opacity(st.card_alpha);
                        obj.snapshot_child(card, snapshot);
                        snapshot.pop();
                    } else {
                        obj.snapshot_child(card, snapshot);
                    }
                }
            }

            snapshot.pop();

            // Subtle accent outline when dragging files over the island.
            if obj.has_css_class("drag-over") {
                let acc = gdk::RGBA::new(
                    pal.accent.0 as f32,
                    pal.accent.1 as f32,
                    pal.accent.2 as f32,
                    1.0,
                );
                snapshot.append_border(&rounded, &[2.0; 4], &[acc; 4]);
            }
            if st.animating {
                eprintln!("[morph]   snapshot({w:.0}x{h:.0}): {:.2}ms", t0.elapsed().as_secs_f64() * 1000.0);
            }
        }
    }
}

glib::wrapper! {
    pub struct IslandMorph(ObjectSubclass<imp::IslandMorph>)
        @extends Widget,
        @implements gtk4::Accessible, gtk4::Buildable, gtk4::ConstraintTarget;
}

impl IslandMorph {
    pub fn new() -> Self {
        let obj: Self = glib::Object::new();
        obj.set_widget_name("morph_box");
        obj.set_overflow(gtk4::Overflow::Hidden);
        obj
    }

    pub fn set_children(&self, pill: &impl IsA<Widget>, card: &impl IsA<Widget>) {
        let imp = self.imp();
        if let Some(old) = imp.pill.borrow_mut().take() {
            old.unparent();
        }
        if let Some(old) = imp.card.borrow_mut().take() {
            old.unparent();
        }
        let pill_w: Widget = pill.clone().upcast();
        let card_w: Widget = card.clone().upcast();
        pill_w.set_parent(self);
        card_w.set_parent(self);
        // Keep both children permanently visible (mapped) so GTK4 never re-validates
        // all 2,000+ CSS nodes in `card` when opening (~400ms stall). Visibility and
        // input are gated by `alpha`, `size_allocate`, and `can_target`.
        pill_w.set_visible(true);
        card_w.set_visible(true);
        pill_w.set_can_target(true);
        card_w.set_can_target(false);
        *imp.pill.borrow_mut() = Some(pill_w);
        *imp.card.borrow_mut() = Some(card_w);
    }

    pub fn set_on_finish(&self, cb: impl Fn(bool) + 'static) {
        *self.imp().on_finish.borrow_mut() = Some(Rc::new(cb));
    }

    pub fn is_animating(&self) -> bool {
        self.imp().state.borrow().animating
    }

    /// Record the timestamp right when a user click / IPC command enters `open_room` or `close`.
    pub fn mark_trigger(&self) {
        self.imp().last_click.set(Some(Instant::now()));
    }

    /// Smoothly morph from the CURRENT rendered size to `expanded` (`true` = card, `false` = pill).
    /// Interruptible mid-flight: if already animating, starts smoothly from the current interpolated size.
    pub fn morph_to(&self, expanded: bool, label: &'static str) {
        let imp = self.imp();
        let (Some(pill), Some(card)) = (imp.pill.borrow().clone(), imp.card.borrow().clone()) else {
            return;
        };

        let trigger_at = imp.last_click.get().unwrap_or_else(Instant::now);
        let setup_start = Instant::now();

        // Cancel any previous tick callback cleanly before starting the new one.
        if let Some(id) = imp.tick_id.borrow_mut().take() {
            id.remove();
        }

        // Capture current rendered size BEFORE making target visible.
        let (start_w, start_h, start_r) = {
            let st = imp.state.borrow();
            if st.animating {
                (st.cur_w, st.cur_h, st.cur_r)
            } else {
                let w = self.width() as f64;
                let h = self.height() as f64;
                if w > 1.0 && h > 1.0 {
                    let r = if st.target_expanded {
                        CARD_RADIUS as f64
                    } else {
                        PILL_RADIUS as f64
                    };
                    (w, h, r)
                } else {
                    let src = if st.target_expanded { &card } else { &pill };
                    let (sw, sh) = measure_child(src);
                    let r = if st.target_expanded {
                        CARD_RADIUS as f64
                    } else {
                        PILL_RADIUS as f64
                    };
                    (sw, sh, r)
                }
            }
        };

        // Gate input immediately on the target child; keep both visible for zero CSS stall.
        pill.set_can_target(!expanded);
        card.set_can_target(expanded);
        pill.set_visible(true);
        card.set_visible(true);

        let target_child = if expanded { &card } else { &pill };
        let (target_w, target_h) = measure_child(target_child);
        let target_r = if expanded {
            CARD_RADIUS as f64
        } else {
            PILL_RADIUS as f64
        };
        let duration_ms = if expanded {
            OPEN_DURATION_MS
        } else {
            CLOSE_DURATION_MS
        };

        let token = {
            let mut st = imp.state.borrow_mut();
            let next_gen = st.anim_gen.wrapping_add(1);
            *st = MorphState {
                target_expanded: expanded,
                animating: true,
                progress: 0.0,
                start_w,
                start_h,
                start_r,
                target_w,
                target_h,
                target_r,
                cur_w: start_w,
                cur_h: start_h,
                cur_r: start_r,
                duration_ms,
                pill_alpha: if expanded { 1.0 } else { 0.0 },
                card_alpha: if expanded { 0.0 } else { 1.0 },
                anim_gen: next_gen,
                needs_target_refresh: true,
            };
            next_gen
        };

        eprintln!(
            "[morph] {label} queued ({start_w:.0}x{start_h:.0} -> {target_w:.0}x{target_h:.0}, setup={:.2}ms)",
            setup_start.elapsed().as_secs_f64() * 1000.0
        );

        self.queue_resize();
        self.queue_draw();

        let state_r = imp.state.clone();
        let pill_r = pill.clone();
        let card_r = card.clone();
        let first_frame_us = Cell::new(None::<i64>);
        let last_frame_us = Cell::new(None::<i64>);
        let frame_count = Cell::new(0_u32);
        let id = self.add_tick_callback(move |w, clock| {
            let now_us = clock.frame_time();
            let Some(this) = w.downcast_ref::<IslandMorph>() else {
                return glib::ControlFlow::Break;
            };
            if state_r.borrow().anim_gen != token {
                return glib::ControlFlow::Break;
            }

            let f_num = frame_count.get() + 1;
            frame_count.set(f_num);

            let start_us = match first_frame_us.get() {
                Some(s) => s,
                None => {
                    first_frame_us.set(Some(now_us));
                    last_frame_us.set(Some(now_us));
                    eprintln!(
                        "[morph] {label} click->first_frame: {:.1}ms",
                        trigger_at.elapsed().as_secs_f64() * 1000.0
                    );
                    now_us
                }
            };
            let dt_ms = ((now_us - last_frame_us.get().unwrap_or(now_us)) as f64 / 1000.0).max(0.0);
            last_frame_us.set(Some(now_us));

            let elapsed_ms = ((now_us - start_us) as f64 / 1000.0).max(0.0);
            let mut finish_expanded = None;
            {
                let mut st = state_r.borrow_mut();
                // Re-measure target once on frame 1 after CSS classes have settled.
                if st.needs_target_refresh {
                    st.needs_target_refresh = false;
                    let tgt = if st.target_expanded { &card_r } else { &pill_r };
                    let (tw, th) = measure_child(tgt);
                    st.target_w = tw;
                    st.target_h = th;
                }

                let t = (elapsed_ms / st.duration_ms).clamp(0.0, 1.0);
                let eased = ease_out_cubic(t);

                st.progress = t;
                st.cur_w = lerp(st.start_w, st.target_w, eased);
                st.cur_h = lerp(st.start_h, st.target_h, eased);
                st.cur_r = lerp(st.start_r, st.target_r, eased);

                // Old content fades out in the first third; new fades in after it.
                let old_alpha = (1.0 - t / FADE_SPLIT).clamp(0.0, 1.0);
                let new_alpha = ((t - FADE_SPLIT) / (1.0 - FADE_SPLIT)).clamp(0.0, 1.0);
                if st.target_expanded {
                    st.pill_alpha = old_alpha;
                    st.card_alpha = new_alpha;
                } else {
                    st.card_alpha = old_alpha;
                    st.pill_alpha = new_alpha;
                }

                eprintln!(
                    "[morph] {label} frame {f_num:>2}: dt={dt_ms:>5.1}ms  t={t:.2}  size={:.0}x{:.0}  r={:.1}  p={:.2} c={:.2}",
                    st.cur_w, st.cur_h, st.cur_r, st.pill_alpha, st.card_alpha
                );

                if t >= 1.0 {
                    st.animating = false;
                    st.cur_w = st.target_w;
                    st.cur_h = st.target_h;
                    st.cur_r = st.target_r;
                    st.pill_alpha = if st.target_expanded { 0.0 } else { 1.0 };
                    st.card_alpha = if st.target_expanded { 1.0 } else { 0.0 };
                    finish_expanded = Some(st.target_expanded);
                }
            }

            this.queue_resize();
            this.queue_draw();

            if let Some(exp) = finish_expanded {
                pill_r.set_can_target(!exp);
                card_r.set_can_target(exp);
                eprintln!(
                    "[morph] {label} done: total={:.1}ms ({f_num} frames)",
                    trigger_at.elapsed().as_secs_f64() * 1000.0
                );
                let cb = this.imp().on_finish.borrow().clone();
                if let Some(cb) = cb {
                    cb(exp);
                }
                *this.imp().tick_id.borrow_mut() = None;
                return glib::ControlFlow::Break;
            }
            glib::ControlFlow::Continue
        });

        *imp.tick_id.borrow_mut() = Some(id);
    }

    /// Snap immediately without animation (used for `toggle_visibility` hide/reset).
    pub fn snap_to(&self, expanded: bool) {
        let imp = self.imp();
        if let Some(id) = imp.tick_id.borrow_mut().take() {
            id.remove();
        }
        let (Some(pill), Some(card)) = (imp.pill.borrow().clone(), imp.card.borrow().clone()) else {
            return;
        };
        pill.set_visible(true);
        card.set_visible(true);
        pill.set_can_target(!expanded);
        card.set_can_target(expanded);
        let tgt = if expanded { &card } else { &pill };
        let (tw, th) = measure_child(tgt);
        let tr = if expanded {
            CARD_RADIUS as f64
        } else {
            PILL_RADIUS as f64
        };
        let mut st = imp.state.borrow_mut();
        st.anim_gen = st.anim_gen.wrapping_add(1);
        st.target_expanded = expanded;
        st.animating = false;
        st.progress = 1.0;
        st.cur_w = tw;
        st.cur_h = th;
        st.cur_r = tr;
        st.target_w = tw;
        st.target_h = th;
        st.target_r = tr;
        st.pill_alpha = if expanded { 0.0 } else { 1.0 };
        st.card_alpha = if expanded { 1.0 } else { 0.0 };
        drop(st);
        self.queue_resize();
        self.queue_draw();
    }
}

impl Default for IslandMorph {
    fn default() -> Self {
        Self::new()
    }
}

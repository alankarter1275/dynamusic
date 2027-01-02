//! Custom GTK4 container widget (`IslandMorph`) that smoothly morphs between
//! the compact `pill`, expanded `banner` (notifications / toasts), and `card`
//! in a single rounded container.
//!
//! Designed specifically to stay fast under Cairo (Intel UHD 605):
//! - Solid rounded fill via `snapshot.push_rounded_clip` + `append_color`
//!   (no animated `box-shadow` or blur).
//! - `measure()` reports the animated `(cur_w, cur_h)` during a transition and
//!   delegates directly to the active child at rest.
//! - `size_allocate()` gives each child its FULL target size centered at the
//!   top, so contents never reflow while morphing.
//! - `add_tick_callback` drives progress from the CURRENT animated size so
//!   rapid transitions interrupt cleanly mid-flight.
//! - Overlapping crossfade: old content fades out over `0.0..0.2` and new
//!   content fades in over `0.1..0.6`, so the island is never an empty box.

use gtk4::gdk;
use gtk4::glib;
use gtk4::graphene;
use gtk4::gsk;
use gtk4::prelude::*;
use gtk4::subclass::prelude::*;
use gtk4::{Orientation, SizeRequestMode, Snapshot, Widget};
use std::cell::{Cell, RefCell};
use std::rc::Rc;

const OPEN_DURATION_MS: f64 = 350.0;
const CLOSE_DURATION_MS: f64 = 350.0;
const PILL_RADIUS: f32 = 22.0;
const BANNER_RADIUS: f32 = 26.0;
const CARD_RADIUS: f32 = 36.0;
const PILL_ART_RADIUS: f64 = 15.0;
const CARD_ART_RADIUS: f64 = 18.0;
const FADE_OUT_END: f64 = 0.2;
const FADE_IN_START: f64 = 0.1;
const FADE_IN_END: f64 = 0.6;

/// `(x, y, width, height, radius)` inside `IslandMorph` coordinates.
type HeroRect = (f64, f64, f64, f64, f64);

struct HeroArt {
    pill_art: Widget,
    card_art: Widget,
    texture: RefCell<Option<gdk::Texture>>,
    can_animate: Rc<dyn Fn() -> bool>,
}

#[inline]
fn lerp_hero(a: HeroRect, b: HeroRect, t: f64) -> HeroRect {
    (
        lerp(a.0, b.0, t),
        lerp(a.1, b.1, t),
        lerp(a.2, b.2, t),
        lerp(a.3, b.3, t),
        lerp(a.4, b.4, t),
    )
}

fn measure_widget_rect(widget: &Widget, relative_to: &Widget, radius: f64) -> Option<HeroRect> {
    if !widget.is_visible() {
        return None;
    }
    let b = widget.compute_bounds(relative_to)?;
    let w = b.width() as f64;
    let h = b.height() as f64;
    if w < 4.0 || h < 4.0 {
        return None;
    }
    Some((b.x() as f64, b.y() as f64, w, h, radius))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
enum MorphTarget {
    #[default]
    Pill,
    Banner,
    Card,
}

impl MorphTarget {
    fn index(self) -> usize {
        match self {
            Self::Pill => 0,
            Self::Banner => 1,
            Self::Card => 2,
        }
    }

    fn radius(self) -> f64 {
        match self {
            Self::Pill => PILL_RADIUS as f64,
            Self::Banner => BANNER_RADIUS as f64,
            Self::Card => CARD_RADIUS as f64,
        }
    }
}

#[inline]
fn lerp(a: f64, b: f64, t: f64) -> f64 {
    a + (b - a) * t
}

/// Evaluates CSS `cubic-bezier(0.2, 0.55, 0.25, 1.0)` (dynisland's curve).
#[inline]
pub(crate) fn dynisland_bezier(t: f64) -> f64 {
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

fn measure_child(child: &Widget) -> (f64, f64) {
    let (req_w, req_h) = child.size_request();
    if req_w > 0 && req_h > 0 {
        return (req_w as f64, req_h as f64);
    }
    let (min_w, nat_w, _, _) = child.measure(Orientation::Horizontal, -1);
    let w = if req_w > 0 {
        req_w
    } else {
        min_w.max(nat_w).max(1)
    };
    let (min_h, nat_h, _, _) = child.measure(Orientation::Vertical, w);
    let h = if req_h > 0 {
        req_h
    } else {
        min_h.max(nat_h).max(1)
    };
    (w as f64, h as f64)
}

fn even_ceil(v: f64) -> i32 {
    let n = v.ceil().max(2.0) as i32;
    (n + 1) & !1
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct MorphState {
    target: MorphTarget,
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
    /// Fixed even container size during an animation so GTK doesn't run
    /// `queue_resize()` or shift screen-centering by ±1px on every frame.
    alloc_w: i32,
    alloc_h: i32,
    duration_ms: f64,
    /// Opacity multipliers for `[Pill, Banner, Card]`.
    start_alphas: [f64; 3],
    alphas: [f64; 3],
    size_only_morph: bool,
    anim_gen: u64,
    needs_target_refresh: bool,
    hero_active: bool,
    hero_needs_measure: bool,
    hero_has_start: bool,
    hero_start: HeroRect,
    hero_end: HeroRect,
    hero_cur: HeroRect,
}

impl Default for MorphState {
    fn default() -> Self {
        Self {
            target: MorphTarget::Pill,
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
            alloc_w: 200,
            alloc_h: 44,
            duration_ms: OPEN_DURATION_MS,
            start_alphas: [1.0, 0.0, 0.0],
            alphas: [1.0, 0.0, 0.0],
            size_only_morph: false,
            anim_gen: 0,
            needs_target_refresh: false,
            hero_active: false,
            hero_needs_measure: false,
            hero_has_start: false,
            hero_start: (0.0, 0.0, 30.0, 30.0, PILL_ART_RADIUS),
            hero_end: (0.0, 0.0, 136.0, 136.0, CARD_ART_RADIUS),
            hero_cur: (0.0, 0.0, 30.0, 30.0, PILL_ART_RADIUS),
        }
    }
}

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct IslandMorph {
        pub pill: RefCell<Option<Widget>>,
        pub banner: RefCell<Option<Widget>>,
        pub card: RefCell<Option<Widget>>,
        pub(super) hero: RefCell<Option<HeroArt>>,
        pub(super) state: Rc<RefCell<MorphState>>,
        pub on_finish: RefCell<Option<Rc<dyn Fn(bool)>>>,
        pub on_collapsed_alloc: RefCell<Option<Rc<dyn Fn()>>>,
        pub last_collapsed_alloc: Cell<(i32, i32)>,
        pub tick_id: RefCell<Option<gtk4::TickCallbackId>>,
    }

    impl IslandMorph {
        pub(super) fn child_for(&self, target: MorphTarget) -> Option<Widget> {
            match target {
                MorphTarget::Pill => self.pill.borrow().clone(),
                MorphTarget::Banner => self.banner.borrow().clone(),
                MorphTarget::Card => self.card.borrow().clone(),
            }
        }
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
            if let Some(banner) = self.banner.borrow_mut().take() {
                banner.unparent();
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
                    Orientation::Horizontal => st.alloc_w.max(2),
                    Orientation::Vertical => st.alloc_h.max(1),
                    _ => 1,
                };
                return (dim, dim, -1, -1);
            }
            if let Some(child) = self.child_for(st.target) {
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

        fn size_allocate(&self, width: i32, height: i32, _baseline: i32) {
            let st = *self.state.borrow();
            let slots = [
                (MorphTarget::Pill, &*self.pill.borrow()),
                (MorphTarget::Banner, &*self.banner.borrow()),
                (MorphTarget::Card, &*self.card.borrow()),
            ];
            for (slot, child_opt) in slots {
                let want = st.animating || st.target == slot;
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
                // Floor division matches GTK's centering in the window so children
                // never wobble ±1px across odd/even widths.
                let x = (width - cw_i).div_euclid(2);
                let alloc = gtk4::Allocation::new(x, 0, cw_i, ch_i);
                child.size_allocate(&alloc, -1);
            }
            if !st.animating && st.target != MorphTarget::Card && width > 20 && height > 20 {
                if self.last_collapsed_alloc.get() != (width, height) {
                    self.last_collapsed_alloc.set((width, height));
                    if let Some(cb) = self.on_collapsed_alloc.borrow().clone() {
                        gtk4::glib::idle_add_local_once(move || {
                            cb();
                        });
                    }
                }
            }
        }

        fn snapshot(&self, snapshot: &Snapshot) {
            let obj = self.obj();
            let w = obj.width() as f32;
            let h = obj.height() as f32;
            if w <= 0.5 || h <= 0.5 {
                return;
            }
            let st = *self.state.borrow();
            let (rx, rw, rh) = if st.animating {
                let cw = (st.cur_w as f32).clamp(1.0, w);
                let ch = (st.cur_h as f32).clamp(1.0, h);
                (((w - cw) * 0.5).max(0.0), cw, ch)
            } else {
                (0.0, w, h)
            };
            let r = (st.cur_r as f32).min(rw * 0.5).min(rh * 0.5).max(0.0);
            let rect = graphene::Rect::new(rx, 0.0, rw, rh);
            let rounded = gsk::RoundedRect::from_rect(rect, r);

            let pal = crate::theme::active_palette();
            // Subtle elevation shift so the shell separates cleanly from a terminal
            // sharing `bg_base`: gently lifted in dark mode, crisper in light mode.
            let luma = 0.2126 * pal.island.0 + 0.7152 * pal.island.1 + 0.0722 * pal.island.2;
            let is_light = luma >= 0.5;
            let bg = if is_light {
                let k = 0.38_f64;
                gdk::RGBA::new(
                    (pal.island.0 + (1.0 - pal.island.0) * k) as f32,
                    (pal.island.1 + (1.0 - pal.island.1) * k) as f32,
                    (pal.island.2 + (1.0 - pal.island.2) * k) as f32,
                    1.0,
                )
            } else {
                let k = 0.24_f64;
                gdk::RGBA::new(
                    (pal.island.0 + (pal.surface_high.0 - pal.island.0) * k) as f32,
                    (pal.island.1 + (pal.surface_high.1 - pal.island.1) * k) as f32,
                    (pal.island.2 + (pal.surface_high.2 - pal.island.2) * k) as f32,
                    1.0,
                )
            };

            snapshot.push_rounded_clip(&rounded);
            snapshot.append_color(&bg, &rect);

            let draw_list = [
                (0usize, self.pill.borrow()),
                (1usize, self.banner.borrow()),
                (2usize, self.card.borrow()),
            ];
            for (idx, child_ref) in draw_list {
                let alpha = st.alphas[idx];
                if alpha <= 0.005 {
                    continue;
                }
                if let Some(child) = child_ref.as_ref() {
                    if child.is_visible() {
                        if alpha < 0.995 {
                            snapshot.push_opacity(alpha);
                            obj.snapshot_child(child, snapshot);
                            snapshot.pop();
                        } else {
                            obj.snapshot_child(child, snapshot);
                        }
                    }
                }
            }

            // Single shared-element hero album art drawn above both fading children.
            if st.hero_active && !st.hero_needs_measure {
                if let Some(hero) = self.hero.borrow().as_ref() {
                    if let Some(tex) = hero.texture.borrow().as_ref() {
                        let (hx, hy, hw, hh, hr) = st.hero_cur;
                        let tw = tex.width() as f32;
                        let th = tex.height() as f32;
                        if hw > 1.0 && hh > 1.0 && tw > 0.5 && th > 0.5 {
                            let hrect = graphene::Rect::new(hx as f32, hy as f32, hw as f32, hh as f32);
                            let hround = gsk::RoundedRect::from_rect(
                                hrect,
                                (hr as f32).min(hw as f32 * 0.5).min(hh as f32 * 0.5),
                            );
                            let scale = (hw as f32 / tw).max(hh as f32 / th);
                            let dw = tw * scale;
                            let dh = th * scale;
                            let dx = hx as f32 + (hw as f32 - dw) * 0.5;
                            let dy = hy as f32 + (hh as f32 - dh) * 0.5;
                            snapshot.push_rounded_clip(&hround);
                            snapshot.append_texture(tex, &graphene::Rect::new(dx, dy, dw, dh));
                            snapshot.pop();
                        }
                    }
                }
            }

            snapshot.pop();

            // Accent outline while dragging files over the island; otherwise a
            // crisp 1px hairline rim so the shell stands out over matching terminals.
            if obj.has_css_class("drag-over") {
                let acc = gdk::RGBA::new(
                    pal.accent.0 as f32,
                    pal.accent.1 as f32,
                    pal.accent.2 as f32,
                    1.0,
                );
                snapshot.append_border(&rounded, &[2.0; 4], &[acc; 4]);
            } else {
                let rim = gdk::RGBA::new(
                    pal.text.0 as f32,
                    pal.text.1 as f32,
                    pal.text.2 as f32,
                    if is_light { 0.12 } else { 0.14 },
                );
                snapshot.append_border(&rounded, &[1.0; 4], &[rim; 4]);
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
        // Keep all children permanently visible (mapped) so GTK4 never re-validates
        // all 2,000+ CSS nodes in `card` when opening (~400ms stall). Visibility and
        // input are gated by `alphas`, `size_allocate`, and `can_target`.
        pill_w.set_visible(true);
        card_w.set_visible(true);
        pill_w.set_can_target(true);
        card_w.set_can_target(false);
        *imp.pill.borrow_mut() = Some(pill_w);
        *imp.card.borrow_mut() = Some(card_w);
    }

    pub fn set_banner(&self, banner: &impl IsA<Widget>) {
        let imp = self.imp();
        if let Some(old) = imp.banner.borrow_mut().take() {
            old.unparent();
        }
        let banner_w: Widget = banner.clone().upcast();
        banner_w.set_parent(self);
        banner_w.set_visible(true);
        banner_w.set_can_target(false);
        *imp.banner.borrow_mut() = Some(banner_w);
    }

    pub fn set_hero_art(
        &self,
        pill_art: &impl IsA<Widget>,
        card_art: &impl IsA<Widget>,
        can_animate: impl Fn() -> bool + 'static,
    ) {
        *self.imp().hero.borrow_mut() = Some(HeroArt {
            pill_art: pill_art.clone().upcast(),
            card_art: card_art.clone().upcast(),
            texture: RefCell::new(None),
            can_animate: Rc::new(can_animate),
        });
    }

    pub fn set_hero_texture(&self, texture: Option<&gdk::Texture>) {
        if let Some(hero) = self.imp().hero.borrow().as_ref() {
            *hero.texture.borrow_mut() = texture.cloned();
        }
    }

    fn restore_hero_real_widgets(&self) {
        if let Some(hero) = self.imp().hero.borrow().as_ref() {
            hero.pill_art.set_opacity(1.0);
            hero.card_art.set_opacity(1.0);
        }
    }

    pub fn set_on_finish(&self, cb: impl Fn(bool) + 'static) {
        *self.imp().on_finish.borrow_mut() = Some(Rc::new(cb));
    }

    pub fn set_on_collapsed_alloc(&self, cb: impl Fn() + 'static) {
        *self.imp().on_collapsed_alloc.borrow_mut() = Some(Rc::new(cb));
    }

    pub fn is_animating(&self) -> bool {
        self.imp().state.borrow().animating
    }

    pub fn is_banner_target(&self) -> bool {
        self.imp().state.borrow().target == MorphTarget::Banner
    }

    /// Smoothly morph from the CURRENT rendered size to `expanded` (`true` = card, `false` = pill).
    pub fn morph_to(&self, expanded: bool) {
        self.morph_to_target(if expanded {
            MorphTarget::Card
        } else {
            MorphTarget::Pill
        });
    }

    /// Smoothly morph the idle pill into the notification/toast banner, or tween
    /// the banner's size if it's already showing.
    pub fn morph_to_banner(&self, already_showing: bool) {
        let imp = self.imp();
        if already_showing && imp.state.borrow().target == MorphTarget::Banner {
            let Some(banner) = imp.banner.borrow().clone() else {
                return;
            };
            let (tw, th) = measure_child(&banner);
            self.morph_size_only(MorphTarget::Banner, tw, th);
            return;
        }
        self.morph_to_target(MorphTarget::Banner);
    }

    fn morph_to_target(&self, target: MorphTarget) {
        let imp = self.imp();
        let Some(target_child) = imp.child_for(target) else {
            return;
        };

        if let Some(id) = imp.tick_id.borrow_mut().take() {
            id.remove();
        }
        // Force `on_collapsed_alloc` to fire again once layout settles after non-card finish.
        imp.last_collapsed_alloc.set((0, 0));

        let (start_w, start_h, start_r, start_alphas, prev_target, prev_hero_active, prev_hero_cur) = {
            let st = imp.state.borrow();
            if st.animating {
                (
                    st.cur_w,
                    st.cur_h,
                    st.cur_r,
                    st.alphas,
                    st.target,
                    st.hero_active && !st.hero_needs_measure,
                    st.hero_cur,
                )
            } else {
                let w = self.width() as f64;
                let h = self.height() as f64;
                let r = st.target.radius();
                let (sw, sh) = if w > 1.0 && h > 1.0 {
                    (w, h)
                } else if let Some(src) = imp.child_for(st.target) {
                    measure_child(&src)
                } else {
                    (200.0, 44.0)
                };
                let mut a = [0.0; 3];
                a[st.target.index()] = 1.0;
                (sw, sh, r, a, st.target, false, st.hero_cur)
            }
        };

        let is_pill_card_pair = matches!(
            (prev_target, target),
            (MorphTarget::Pill, MorphTarget::Card) | (MorphTarget::Card, MorphTarget::Pill)
        );
        let hero_active = is_pill_card_pair
            && imp.hero.borrow().as_ref().is_some_and(|h| {
                h.texture.borrow().is_some() && (h.can_animate)()
            });
        if hero_active {
            if let Some(hero) = imp.hero.borrow().as_ref() {
                hero.pill_art.set_opacity(0.0);
                hero.card_art.set_opacity(0.0);
            }
        } else {
            self.restore_hero_real_widgets();
        }

        self.apply_can_target(target);

        let (target_w, target_h) = measure_child(&target_child);
        let target_r = target.radius();
        let duration_ms = match target {
            MorphTarget::Pill => CLOSE_DURATION_MS,
            MorphTarget::Banner | MorphTarget::Card => OPEN_DURATION_MS,
        };

        let token = {
            let mut st = imp.state.borrow_mut();
            let next_gen = st.anim_gen.wrapping_add(1);
            *st = MorphState {
                target,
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
                alloc_w: even_ceil(start_w.max(target_w)),
                alloc_h: start_h.max(target_h).ceil().max(1.0) as i32,
                duration_ms,
                start_alphas,
                alphas: start_alphas,
                size_only_morph: false,
                anim_gen: next_gen,
                needs_target_refresh: true,
                hero_active,
                hero_needs_measure: hero_active,
                hero_has_start: prev_hero_active && hero_active,
                hero_start: prev_hero_cur,
                hero_end: prev_hero_cur,
                hero_cur: prev_hero_cur,
            };
            next_gen
        };

        self.start_tick(token);
    }

    /// Smoothly tween card size while already expanded (room switch, queue/lyrics,
    /// subpage resize, calendar expand) without ever showing the pill.
    /// Returns `true` if a morph animation started (or updated in flight).
    pub fn morph_card_to(&self, target_w: f64, target_h: f64) -> bool {
        self.morph_size_only(MorphTarget::Card, target_w, target_h)
    }

    fn morph_size_only(&self, target: MorphTarget, target_w: f64, target_h: f64) -> bool {
        let imp = self.imp();
        if imp.child_for(target).is_none() {
            return false;
        }

        let tw = target_w.max(1.0);
        let th = target_h.max(1.0);
        let tr = target.radius();

        {
            let mut st = imp.state.borrow_mut();
            if st.animating && st.target == target && !st.size_only_morph {
                // Mid crossfade into `target`: update target size without cutting off fade,
                // and prevent frame 1's `needs_target_refresh` from clobbering it back.
                st.target_w = tw;
                st.target_h = th;
                st.needs_target_refresh = false;
                let aw = even_ceil(st.start_w.max(tw));
                let ah = st.start_h.max(th).ceil().max(1.0) as i32;
                if aw > st.alloc_w {
                    st.alloc_w = aw;
                }
                if ah > st.alloc_h {
                    st.alloc_h = ah;
                }
                return true;
            }
        }

        let (start_w, start_h, start_r, same_target) = {
            let st = imp.state.borrow();
            let sw = if st.animating {
                st.cur_w
            } else {
                self.width() as f64
            };
            let sh = if st.animating {
                st.cur_h
            } else {
                self.height() as f64
            };
            let sr = if st.animating { st.cur_r } else { tr };
            let same = st.target == target
                && !st.animating
                && (sw - tw).abs() < 1.0
                && (sh - th).abs() < 1.0;
            (sw.max(1.0), sh.max(1.0), sr, same)
        };
        if same_target {
            return false;
        }

        if let Some(id) = imp.tick_id.borrow_mut().take() {
            id.remove();
        }
        if target != MorphTarget::Card {
            imp.last_collapsed_alloc.set((0, 0));
        }

        self.restore_hero_real_widgets();
        self.apply_can_target(target);
        let mut alphas = [0.0; 3];
        alphas[target.index()] = 1.0;

        let token = {
            let mut st = imp.state.borrow_mut();
            let next_gen = st.anim_gen.wrapping_add(1);
            *st = MorphState {
                target,
                animating: true,
                progress: 0.0,
                start_w,
                start_h,
                start_r,
                target_w: tw,
                target_h: th,
                target_r: tr,
                cur_w: start_w,
                cur_h: start_h,
                cur_r: start_r,
                alloc_w: even_ceil(start_w.max(tw)),
                alloc_h: start_h.max(th).ceil().max(1.0) as i32,
                duration_ms: OPEN_DURATION_MS,
                start_alphas: alphas,
                alphas,
                size_only_morph: true,
                anim_gen: next_gen,
                needs_target_refresh: false,
                hero_active: false,
                hero_needs_measure: false,
                hero_has_start: false,
                hero_start: st.hero_cur,
                hero_end: st.hero_cur,
                hero_cur: st.hero_cur,
            };
            next_gen
        };

        self.start_tick(token);
        true
    }

    fn apply_can_target(&self, target: MorphTarget) {
        let imp = self.imp();
        if let Some(pill) = imp.pill.borrow().as_ref() {
            pill.set_visible(true);
            pill.set_can_target(target == MorphTarget::Pill);
        }
        if let Some(banner) = imp.banner.borrow().as_ref() {
            banner.set_visible(true);
            banner.set_can_target(target == MorphTarget::Banner);
        }
        if let Some(card) = imp.card.borrow().as_ref() {
            card.set_visible(true);
            card.set_can_target(target == MorphTarget::Card);
        }
    }

    fn start_tick(&self, token: u64) {
        let imp = self.imp();
        self.queue_resize();
        self.queue_draw();

        let state_r = imp.state.clone();
        let first_frame_us = Cell::new(None::<i64>);
        let id = self.add_tick_callback(move |w, clock| {
            let now_us = clock.frame_time();
            let Some(this) = w.downcast_ref::<IslandMorph>() else {
                return glib::ControlFlow::Break;
            };
            if state_r.borrow().anim_gen != token {
                return glib::ControlFlow::Break;
            }

            let start_us = match first_frame_us.get() {
                Some(s) => s,
                None => {
                    first_frame_us.set(Some(now_us));
                    now_us
                }
            };

            let elapsed_ms = ((now_us - start_us) as f64 / 1000.0).max(0.0);
            let mut finish_target = None;
            let mut need_resize = false;
            let mut abort_hero = false;
            {
                let mut st = state_r.borrow_mut();
                // Re-measure target once on frame 1 after size requests have settled.
                if st.needs_target_refresh {
                    st.needs_target_refresh = false;
                    if let Some(tgt) = this.imp().child_for(st.target) {
                        let (tw, th) = measure_child(&tgt);
                        st.target_w = tw;
                        st.target_h = th;
                        let aw = even_ceil(st.start_w.max(tw));
                        let ah = st.start_h.max(th).ceil().max(1.0) as i32;
                        if aw > st.alloc_w || ah > st.alloc_h {
                            st.alloc_w = aw;
                            st.alloc_h = ah;
                            need_resize = true;
                        }
                    }
                }
                // Wait until `alloc_w/alloc_h` isn't growing before locking hero art rects.
                if st.hero_active && st.hero_needs_measure && !need_resize {
                    let measured = this.imp().hero.borrow().as_ref().and_then(|hero| {
                        let self_w: &Widget = this.upcast_ref();
                        let pill_r = measure_widget_rect(&hero.pill_art, self_w, PILL_ART_RADIUS)?;
                        let card_r = measure_widget_rect(&hero.card_art, self_w, CARD_ART_RADIUS)?;
                        Some((pill_r, card_r))
                    });
                    if let Some((pill_r, card_r)) = measured {
                        let (s, e) = if st.target == MorphTarget::Card {
                            (pill_r, card_r)
                        } else {
                            (card_r, pill_r)
                        };
                        st.hero_start = if st.hero_has_start { st.hero_start } else { s };
                        st.hero_end = e;
                        st.hero_cur = st.hero_start;
                        st.hero_needs_measure = false;
                    } else {
                        st.hero_active = false;
                        st.hero_needs_measure = false;
                        abort_hero = true;
                    }
                }

                let t = (elapsed_ms / st.duration_ms).clamp(0.0, 1.0);
                let eased = dynisland_bezier(t);

                st.progress = t;
                st.cur_w = lerp(st.start_w, st.target_w, eased);
                st.cur_h = lerp(st.start_h, st.target_h, eased);
                st.cur_r = lerp(st.start_r, st.target_r, eased);
                if st.hero_active && !st.hero_needs_measure {
                    st.hero_cur = lerp_hero(st.hero_start, st.hero_end, eased);
                }

                if st.size_only_morph {
                    let mut a = [0.0; 3];
                    a[st.target.index()] = 1.0;
                    st.alphas = a;
                } else {
                    // Overlapping crossfade starting from current opacities:
                    // old fades out 0.0..0.2, new fades in 0.1..0.6.
                    let out_t = (t / FADE_OUT_END).clamp(0.0, 1.0);
                    let in_t =
                        ((t - FADE_IN_START) / (FADE_IN_END - FADE_IN_START)).clamp(0.0, 1.0);
                    let tgt_idx = st.target.index();
                    for i in 0..3 {
                        if i == tgt_idx {
                            st.alphas[i] = lerp(st.start_alphas[i], 1.0, in_t);
                        } else {
                            st.alphas[i] = lerp(st.start_alphas[i], 0.0, out_t);
                        }
                    }
                }

                if t >= 1.0 {
                    st.animating = false;
                    st.size_only_morph = false;
                    st.hero_active = false;
                    st.hero_needs_measure = false;
                    st.cur_w = st.target_w;
                    st.cur_h = st.target_h;
                    st.cur_r = st.target_r;
                    let mut a = [0.0; 3];
                    a[st.target.index()] = 1.0;
                    st.alphas = a;
                    finish_target = Some(st.target);
                }
            }

            if abort_hero {
                this.restore_hero_real_widgets();
            }

            if need_resize || finish_target.is_some() {
                this.queue_resize();
            }
            this.queue_draw();

            if let Some(tgt) = finish_target {
                this.restore_hero_real_widgets();
                this.apply_can_target(tgt);
                let cb = this.imp().on_finish.borrow().clone();
                if let Some(cb) = cb {
                    cb(tgt == MorphTarget::Card);
                }
                *this.imp().tick_id.borrow_mut() = None;
                return glib::ControlFlow::Break;
            }
            glib::ControlFlow::Continue
        });

        *imp.tick_id.borrow_mut() = Some(id);
    }

    /// Snap immediately without animation (used for `toggle_visibility` hide/reset and fast OSD).
    pub fn snap_to(&self, expanded: bool) {
        let imp = self.imp();
        if let Some(id) = imp.tick_id.borrow_mut().take() {
            id.remove();
        }
        let target = if expanded {
            MorphTarget::Card
        } else {
            MorphTarget::Pill
        };
        let Some(tgt) = imp.child_for(target) else {
            return;
        };
        self.restore_hero_real_widgets();
        self.apply_can_target(target);
        let (tw, th) = measure_child(&tgt);
        let tr = target.radius();
        let mut alphas = [0.0; 3];
        alphas[target.index()] = 1.0;
        let mut st = imp.state.borrow_mut();
        st.anim_gen = st.anim_gen.wrapping_add(1);
        st.target = target;
        st.animating = false;
        st.hero_active = false;
        st.hero_needs_measure = false;
        st.progress = 1.0;
        st.cur_w = tw;
        st.cur_h = th;
        st.cur_r = tr;
        st.target_w = tw;
        st.target_h = th;
        st.target_r = tr;
        st.alphas = alphas;
        imp.last_collapsed_alloc.set((0, 0));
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

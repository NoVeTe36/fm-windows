//! A movie in a preview: one picture until the person wants it to play.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use fm_engine::{Frame, MovieFacts, Player, PreviewError, PreviewSource, SoundOutput};
use gpui::{
    AnyElement, Bounds, Context, Global, Hitbox, HitboxBehavior, ImageSource, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, ObjectFit, Pixels, Point, Render, RenderImage,
    Role, Window, canvas, div, fill, img, point, prelude::*, px, relative, size,
};

use crate::browser_view::ICONS;
use crate::icon_cache::render_image;
use crate::text;
use crate::theme::Theme;

const ICON_PLAY: &str = "\u{E768}";
const ICON_PAUSE: &str = "\u{E769}";
const ICON_SOUND: &str = "\u{E767}";
const ICON_MUTED: &str = "\u{E74F}";

const BAR_HEIGHT: f32 = 44.0;

/// The line that shows how far it is, and the dot on it.
const LINE: f32 = 4.0;
const DOT: f32 = 12.0;

/// Whether the person wants no sound, for all movies until the window is closed.
#[derive(Clone, Copy, Default)]
struct Muted(bool);

impl Global for Muted {}

/// What plays a movie, and where it is.
pub(crate) struct Origin {
    pub(crate) source: Arc<dyn PreviewSource>,
    pub(crate) sounds: Arc<dyn SoundOutput>,
    pub(crate) path: PathBuf,
    /// The largest size of its pictures, in pixels.
    pub(crate) within: (u32, u32),
}

pub(crate) struct Film {
    pub(crate) facts: MovieFacts,
    origin: Origin,
    image: Option<Arc<RenderImage>>,
    /// Only between the first press of the button and the end. Without it the file is open
    /// nowhere, so that it can be moved or deleted.
    player: Option<Player>,
    /// Where it is, or would begin.
    at: Duration,
    is_playing: bool,
    /// After a jump, until its picture is there.
    is_waiting: bool,
    error: Option<PreviewError>,
    /// While the mouse holds the dot: whether it plays on afterwards.
    held: Option<bool>,
    /// Where to go once the last jump is done.
    next: Option<Duration>,
    /// The next picture of the screen is waited for.
    is_ticking: bool,
}

impl Film {
    /// Nothing if the picture is not what it says.
    pub(crate) fn new(facts: MovieFacts, first: Frame, origin: Origin) -> Option<Self> {
        Some(Self {
            facts,
            origin,
            image: Some(render_image(first.width, first.height, first.bgra)?),
            player: None,
            at: Duration::ZERO,
            is_playing: false,
            is_waiting: false,
            error: None,
            held: None,
            next: None,
            is_ticking: false,
        })
    }

    /// Whether the person did nothing with it yet.
    pub(crate) fn is_untouched(&self) -> bool {
        self.player.is_none() && self.at.is_zero()
    }

    /// Where it is, and whether it plays.
    #[cfg(test)]
    pub(crate) fn now(&self) -> (Duration, bool) {
        (self.at, self.is_playing)
    }

    /// Ends it and gives back the memory.
    pub(crate) fn close(&mut self, cx: &mut Context<Self>) {
        self.player = None;
        self.is_playing = false;
        self.is_waiting = false;
        self.held = None;
        self.next = None;
        self.show(None, cx);
    }

    fn show(&mut self, image: Option<Arc<RenderImage>>, cx: &mut Context<Self>) {
        if let Some(before) = std::mem::replace(&mut self.image, image) {
            cx.drop_image(before, None);
        }
        cx.notify();
    }

    fn start(&mut self, cx: &mut Context<Self>) -> &Player {
        let is_muted = cx.try_global::<Muted>().copied().unwrap_or_default().0;
        // One that is over is closed.
        if self
            .player
            .as_ref()
            .is_some_and(|player| player.look().is_over)
        {
            self.player = None;
        }
        self.is_waiting |= self.player.is_none();
        self.player.get_or_insert_with(|| {
            Player::new(
                Arc::clone(&self.origin.source),
                Arc::clone(&self.origin.sounds),
                self.origin.path.clone(),
                self.origin.within,
                self.at,
                is_muted,
            )
        })
    }

    pub(crate) fn play(&mut self, cx: &mut Context<Self>) {
        self.error = None;
        self.start(cx).play();
        self.is_playing = true;
        cx.notify();
    }

    pub(crate) fn pause(&mut self, cx: &mut Context<Self>) {
        if let Some(player) = &self.player {
            player.pause();
            self.is_playing = false;
            cx.notify();
        }
    }

    fn toggle(&mut self, cx: &mut Context<Self>) {
        if self.is_playing {
            self.pause(cx);
        } else {
            self.play(cx);
        }
    }

    fn hold(&mut self, cx: &mut Context<Self>) {
        self.held = Some(self.is_playing);
        self.pause(cx);
    }

    fn let_go(&mut self, cx: &mut Context<Self>) {
        if self.held.take() == Some(true) {
            self.play(cx);
        }
    }

    pub(crate) fn jump(&mut self, to: Duration, cx: &mut Context<Self>) {
        self.at = to.min(self.facts.length);
        self.error = None;
        if self.is_waiting && self.player.is_some() {
            // Otherwise no picture would ever be done while the mouse moves.
            self.next = Some(self.at);
            cx.notify();
            return;
        }
        let (at, is_playing) = (self.at, self.is_playing);
        let is_new = self.player.is_none();
        let player = self.start(cx);
        if !is_new {
            player.jump(at);
        } else if !is_playing {
            player.pause();
        }
        self.is_waiting = true;
        cx.notify();
    }

    fn mute(&mut self, cx: &mut Context<Self>) {
        let is_muted = !cx.try_global::<Muted>().copied().unwrap_or_default().0;
        cx.set_global(Muted(is_muted));
        if let Some(player) = &self.player {
            player.set_muted(is_muted);
        }
        cx.notify();
    }

    /// Looks with each picture of the screen whether the movie has a new one, too.
    fn watch(&mut self, window: &Window, cx: &Context<Self>) {
        if self.is_ticking || !(self.is_playing || self.is_waiting) {
            return;
        }
        self.is_ticking = true;
        let this = cx.weak_entity();
        window.on_next_frame(move |window, cx| {
            // Fails only when the movie is gone.
            let _ = this.update(cx, |this, cx| {
                this.is_ticking = false;
                this.tick(cx);
                this.watch(window, cx);
            });
        });
    }

    fn tick(&mut self, cx: &mut Context<Self>) {
        let Some(player) = &self.player else {
            return;
        };
        let frame = player.frame();
        let look = player.look();
        let is_new = look.is_playing != self.is_playing || look.error.is_some();
        self.is_playing = look.is_playing;
        self.is_waiting &= frame.is_none() && look.error.is_none() && !look.is_over;
        if look.at.as_secs() != self.at.as_secs() || is_new {
            cx.notify();
        }
        if self.next.is_none() {
            self.at = look.at;
        }
        if let Some(frame) = frame {
            // One that is not what it says is left out.
            if let Some(image) = render_image(frame.width, frame.height, frame.bgra) {
                self.show(Some(image), cx);
            }
        }
        if look.error.is_some() || look.is_over {
            self.error = look.error;
            self.player = None;
            self.next = None;
            // The next time it begins at the start.
            self.at = Duration::ZERO;
            cx.notify();
        }
        if !self.is_waiting
            && let Some(next) = self.next.take()
        {
            self.jump(next, cx);
        }
    }

    /// The part of it that is over, from 0 to 1.
    fn part(&self) -> f32 {
        if self.facts.length.is_zero() {
            return 0.0;
        }
        (self.at.as_secs_f32() / self.facts.length.as_secs_f32()).clamp(0.0, 1.0)
    }

    fn button(
        selector: &'static str,
        label: &'static str,
        icon: &'static str,
        theme: &Theme,
    ) -> gpui::Stateful<gpui::Div> {
        let lit = theme.lit;
        div()
            .id(selector)
            .debug_selector(|| selector.to_owned())
            .role(Role::Button)
            .aria_label(label)
            .flex_none()
            .size(px(32.0))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(4.0))
            .font_family(ICONS)
            .text_size(px(14.0))
            .hover(move |button| button.bg(lit))
            .child(icon)
    }

    /// How far it is. The mouse leads it elsewhere.
    fn line(&self, theme: &Theme, cx: &Context<Self>) -> impl IntoElement + use<> {
        let part = self.part();
        let length = self.facts.length;
        let colors = (theme.border, theme.accent);
        let this = cx.weak_entity();
        // What lies on top of the line takes the mouse.
        let prepaint = |bounds, window: &mut Window, _: &mut gpui::App| {
            window.insert_hitbox(bounds, HitboxBehavior::Normal)
        };
        let paint = move |bounds: Bounds<Pixels>,
                          hitbox: Hitbox,
                          window: &mut Window,
                          _: &mut gpui::App| {
            let middle = bounds.center().y;
            let line = |from: Pixels, to: Pixels| {
                let start = point(from, middle - px(LINE / 2.0));
                Bounds::new(start, size(to - from, px(LINE)))
            };
            let at = bounds.left() + bounds.size.width * part;
            window.paint_quad(
                fill(line(bounds.left(), bounds.right()), colors.0).corner_radii(px(LINE / 2.0)),
            );
            window.paint_quad(fill(line(bounds.left(), at), colors.1).corner_radii(px(LINE / 2.0)));
            let dot = Bounds::new(
                point(at - px(DOT / 2.0), middle - px(DOT / 2.0)),
                size(px(DOT), px(DOT)),
            );
            window.paint_quad(fill(dot, colors.1).corner_radii(px(DOT / 2.0)));

            let time = move |position: Point<Pixels>| {
                let part = (position.x - bounds.left()) / bounds.size.width.max(px(1.0));
                length.mul_f32(part.clamp(0.0, 1.0))
            };
            let view = this.clone();
            window.on_mouse_event(move |event: &MouseDownEvent, phase, window, cx| {
                let is_here = event.button == MouseButton::Left && hitbox.is_hovered(window);
                if phase.bubble() && is_here {
                    // Fails only when the movie is gone.
                    let _ = view.update(cx, |view, cx| {
                        view.hold(cx);
                        view.jump(time(event.position), cx);
                    });
                }
            });
            let view = this.clone();
            window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                if !phase.bubble() {
                    return;
                }
                let _ = view.update(cx, |view, cx| {
                    if view.held.is_none() {
                        return;
                    }
                    if event.pressed_button == Some(MouseButton::Left) {
                        view.jump(time(event.position), cx);
                    } else {
                        // The button came up outside of the window.
                        view.let_go(cx);
                    }
                });
            });
            window.on_mouse_event(move |_: &MouseUpEvent, _, _, cx| {
                let _ = this.update(cx, Self::let_go);
            });
        };
        div()
            .id("movie line")
            .debug_selector(|| "movie line".to_owned())
            .role(Role::Slider)
            .aria_label(text::MOVIE_LINE)
            .aria_min_numeric_value(0.0)
            .aria_max_numeric_value(length.as_secs_f64())
            .aria_numeric_value(self.at.as_secs_f64())
            .flex_1()
            .min_w_0()
            .h_full()
            .cursor_pointer()
            .child(canvas(prepaint, paint).size_full())
    }

    fn controls(&self, theme: &Theme, cx: &Context<Self>) -> AnyElement {
        let (label, icon) = if self.is_playing || self.held == Some(true) {
            (text::MOVIE_PAUSE, ICON_PAUSE)
        } else {
            (text::MOVIE_PLAY, ICON_PLAY)
        };
        let is_muted = cx.try_global::<Muted>().copied().unwrap_or_default().0;
        let (sound_label, sound_icon) = if is_muted {
            (text::MOVIE_UNMUTE, ICON_MUTED)
        } else {
            (text::MOVIE_MUTE, ICON_SOUND)
        };
        let is_long = !self.facts.length.is_zero();
        let times = if is_long {
            format!(
                "{} / {}",
                text::clock(self.at),
                text::clock(self.facts.length)
            )
        } else {
            text::clock(self.at)
        };
        div()
            .flex_none()
            .h(px(BAR_HEIGHT))
            .px_2()
            .flex()
            .items_center()
            .gap_2()
            .border_t_1()
            .border_color(theme.border)
            .child(
                Self::button("play movie", label, icon, theme)
                    .on_click(cx.listener(|this, _, _, cx| this.toggle(cx))),
            )
            // Nobody can say where to go in a movie of unknown length.
            .when(is_long, |bar| bar.child(self.line(theme, cx)))
            .when(!is_long, |bar| bar.child(div().flex_1()))
            .child(
                div()
                    .flex_none()
                    .text_size(px(12.0))
                    .text_color(theme.muted)
                    .child(times),
            )
            .when(self.facts.sound.is_some(), |bar| {
                bar.child(
                    Self::button("mute movie", sound_label, sound_icon, theme)
                        .on_click(cx.listener(|this, _, _, cx| this.mute(cx))),
                )
            })
            .into_any_element()
    }
}

impl Render for Film {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.watch(window, cx);
        let theme = Theme::of(cx);
        let picture = self.image.as_ref().map(|image| {
            img(ImageSource::Render(Arc::clone(image)))
                .size_full()
                .object_fit(ObjectFit::ScaleDown)
        });
        // Large, so that a movie is known as one at first sight.
        let sign = (!self.is_playing && self.is_untouched()).then(|| {
            div()
                .absolute()
                .top(relative(0.5))
                .left(relative(0.5))
                .mt(px(-32.0))
                .ml(px(-32.0))
                .size(px(64.0))
                .flex()
                .items_center()
                .justify_center()
                .rounded_full()
                .bg(gpui::black().opacity(0.6))
                .text_color(gpui::white())
                .font_family(ICONS)
                .text_size(px(28.0))
                .child(ICON_PLAY)
        });
        let bottom = match self.error {
            Some(error) => div()
                .flex_none()
                .p_3()
                .text_center()
                .text_color(theme.muted)
                .child(text::no_preview(error))
                .into_any_element(),
            None => self.controls(&theme, cx),
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(
                div()
                    .id("movie")
                    .debug_selector(|| "movie".to_owned())
                    .role(Role::Image)
                    .aria_label(text::MOVIE)
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .on_click(cx.listener(|this, _, _, cx| this.toggle(cx)))
                    .children(picture)
                    .children(sign),
            )
            .child(bottom)
    }
}

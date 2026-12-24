use gpui::{
    App, Context, EventEmitter, FocusHandle, KeyBinding, Render, Role, Toggled, Window, actions,
    div, prelude::*, px, rgba,
};

use crate::jobs_view::button;
use crate::text::{self, Prompt};
use crate::theme::Theme;

actions!(question, [Next, Previous, Dismiss]);

pub fn bind_keys(cx: &mut App) {
    let question = Some("Question");
    cx.bind_keys([
        KeyBinding::new("tab", Next, question),
        KeyBinding::new("right", Next, question),
        KeyBinding::new("down", Next, question),
        KeyBinding::new("shift-tab", Previous, question),
        KeyBinding::new("left", Previous, question),
        KeyBinding::new("up", Previous, question),
        KeyBinding::new("escape", Dismiss, question),
    ]);
}

/// The person decided.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Decided {
    /// Pressed the button at this place.
    Button {
        ix: usize,
        for_all: bool,
    },
    Dismissed,
}

/// A question on top of everything else. The first button is the harmless one, and has the
/// keyboard in the beginning.
pub struct QuestionView {
    prompt: Prompt,
    for_all: bool,
    /// One for each button, and the last one for the box to tick.
    handles: Vec<FocusHandle>,
}

impl EventEmitter<Decided> for QuestionView {}

impl QuestionView {
    pub fn new(prompt: Prompt, cx: &mut Context<Self>) -> Self {
        let places = prompt.buttons.len() + usize::from(prompt.can_repeat);
        Self {
            prompt,
            for_all: false,
            handles: (0..places).map(|_| cx.focus_handle()).collect(),
        }
    }

    #[cfg(test)]
    pub fn prompt(&self) -> &Prompt {
        &self.prompt
    }

    pub fn focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.handles.iter().any(|handle| handle.is_focused(window)) {
            window.focus(&self.handles[0], cx);
        }
        cx.notify();
    }

    fn step(&self, by: usize, window: &mut Window, cx: &mut Context<Self>) {
        let is_here = |handle: &FocusHandle| handle.is_focused(window);
        let here = self.handles.iter().position(is_here).unwrap_or(0);
        window.focus(&self.handles[(here + by) % self.handles.len()], cx);
        cx.notify();
    }

    fn toggle(&mut self, cx: &mut Context<Self>) {
        self.for_all = !self.for_all;
        cx.notify();
    }
}

impl Render for QuestionView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::of(cx);
        let prompt = &self.prompt;
        let whole = prompt.whole();
        let buttons: Vec<_> = prompt
            .buttons
            .iter()
            .zip(&self.handles)
            .enumerate()
            .map(|(ix, (choice, handle))| {
                let decide = cx.listener(move |this, _, _, cx| {
                    let for_all = this.for_all;
                    cx.emit(Decided::Button { ix, for_all });
                });
                button(("choice", ix), choice.label, cx, decide)
                    // Read out with the button that has the keyboard, also when the reader
                    // passes over the question itself.
                    .aria_description(whole.clone())
                    .track_focus(handle)
                    .when(choice.is_dangerous, |button| button.text_color(theme.error))
            })
            .collect();
        let repeat = prompt.can_repeat.then(|| {
            let mark = if self.for_all { "\u{E73E}" } else { "" };
            div()
                .id("for all")
                .role(Role::CheckBox)
                .aria_label(text::FOR_ALL)
                .aria_toggled(if self.for_all {
                    Toggled::True
                } else {
                    Toggled::False
                })
                .track_focus(&self.handles[prompt.buttons.len()])
                .flex()
                .items_center()
                .gap_2()
                .px_1()
                .rounded(px(4.0))
                .border_1()
                .border_color(theme.background)
                .focus(|this| this.border_color(theme.accent))
                .on_click(cx.listener(|this, _, _, cx| this.toggle(cx)))
                .child(
                    div()
                        .size(px(16.0))
                        .flex()
                        .items_center()
                        .justify_center()
                        .border_1()
                        .border_color(theme.muted)
                        .rounded(px(3.0))
                        .font_family(crate::browser_view::ICONS)
                        .text_size(px(11.0))
                        .child(mark),
                )
                .child(text::FOR_ALL)
        });
        div()
            .id("question")
            .key_context("Question")
            .on_action(cx.listener(|this, _: &Next, window, cx| this.step(1, window, cx)))
            .on_action(cx.listener(|this, _: &Previous, window, cx| {
                this.step(this.handles.len() - 1, window, cx);
            }))
            .on_action(cx.listener(|_, _: &Dismiss, _, cx| cx.emit(Decided::Dismissed)))
            .occlude()
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .bg(rgba(0x00000066))
            .child(
                div()
                    .id("question box")
                    .role(Role::AlertDialog)
                    .aria_label(prompt.title.clone())
                    .aria_description(prompt.lines.join("\n"))
                    .w(px(560.0))
                    .max_w_full()
                    .max_h_full()
                    .p_4()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .rounded(px(8.0))
                    .border_1()
                    .border_color(theme.border)
                    .bg(theme.background)
                    .child(
                        div()
                            .flex_none()
                            .text_size(px(16.0))
                            .child(prompt.title.clone()),
                    )
                    .child(
                        div()
                            .id("details")
                            .flex()
                            .flex_col()
                            .gap_1()
                            .min_h_0()
                            .max_h(px(260.0))
                            .overflow_y_scroll()
                            .text_color(theme.muted)
                            .children(prompt.lines.iter().map(|line| div().child(line.clone()))),
                    )
                    .children(repeat)
                    .child(
                        div()
                            .flex()
                            .flex_none()
                            .flex_wrap()
                            .justify_end()
                            .gap_2()
                            .children(buttons),
                    ),
            )
    }
}

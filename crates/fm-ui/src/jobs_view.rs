use fm_engine::ops::Summary;
use gpui::{
    AnyElement, App, ClickEvent, Context, MouseButton, Render, Role, SharedString, Window, div,
    prelude::*, px, relative,
};

use crate::jobs::{Job, JobList, ShowErrors, State};
use crate::text;
use crate::theme::Theme;

const JOB_HEIGHT: f32 = 34.0;
/// More jobs than this scroll.
const JOBS_SHOWN: f32 = 4.5;
const BAR_WIDTH: f32 = 140.0;

/// A button with a word on it. The keyboard gets to it with Tab, a click leaves the keyboard
/// where it is.
pub fn button(
    id: impl Into<gpui::ElementId>,
    label: impl Into<SharedString>,
    cx: &App,
    act: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> gpui::Stateful<gpui::Div> {
    let theme = Theme::of(cx);
    let label = label.into();
    div()
        .id(id)
        .role(Role::Button)
        .aria_label(label.clone())
        .flex_none()
        .px_3()
        .h(px(26.0))
        .flex()
        .items_center()
        .rounded(px(4.0))
        .border_1()
        .border_color(theme.border)
        .bg(theme.field)
        .hover(|button| button.bg(theme.hovered))
        .focus(|button| button.border_color(theme.accent))
        .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
        .on_click(act)
        .child(label)
}

impl JobList {
    fn act(
        &self,
        what: &'static str,
        job: &Job,
        label: &'static str,
        cx: &mut Context<Self>,
        act: impl Fn(&mut Self, u64, &mut Context<Self>) + 'static,
    ) -> AnyElement {
        let id = job.id;
        button(
            (what, id),
            label,
            cx,
            cx.listener(move |this, _, _, cx| act(this, id, cx)),
        )
        .aria_description(text::job(&job.request))
        .tab_index(0)
        .into_any_element()
    }

    fn progress(&self, job: &Job, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let theme = Theme::of(cx);
        let is_paused = job.control.is_paused();
        let is_stopping = job.control.is_stopped();
        let (percent, line) = text::progress(&job.progress, is_paused, is_stopping);
        let mut parts = vec![
            div()
                .id(("progress", job.id))
                .role(Role::ProgressIndicator)
                .aria_label(text::job(&job.request))
                .aria_value(line.clone())
                .when_some(percent, |bar, percent| {
                    bar.aria_numeric_value(f64::from(percent))
                        .aria_min_numeric_value(0.0)
                        .aria_max_numeric_value(100.0)
                })
                .flex_none()
                .w(px(BAR_WIDTH))
                .h(px(6.0))
                .rounded(px(3.0))
                .overflow_hidden()
                .bg(theme.border)
                .child(
                    div()
                        .h_full()
                        .w(relative(f32::from(percent.unwrap_or(0)) / 100.0))
                        .bg(theme.accent),
                )
                .into_any_element(),
            div()
                .flex_none()
                .text_color(theme.muted)
                .child(line)
                .into_any_element(),
        ];
        if !is_stopping {
            // The same button, so that it keeps the keyboard.
            let pause = if is_paused {
                self.act("pause", job, text::RESUME, cx, |this, id, cx| {
                    this.set_paused(id, false, cx);
                })
            } else {
                self.act("pause", job, text::PAUSE, cx, |this, id, cx| {
                    this.set_paused(id, true, cx);
                })
            };
            if job.can_pause() {
                parts.push(pause);
            }
            parts.push(self.act("stop", job, text::STOP, cx, Self::stop));
        }
        parts
    }

    fn outcome(&self, job: &Job, summary: &Summary, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let mut parts = Vec::new();
        if !summary.failed.is_empty() || !summary.left_behind.is_empty() {
            parts.push(self.act("errors", job, text::SHOW_ERRORS, cx, |_, id, cx| {
                cx.emit(ShowErrors(id));
            }));
        }
        if !summary.again(&job.request).is_empty() {
            parts.push(self.act("retry", job, text::RETRY, cx, Self::retry));
        }
        parts.push(self.act("dismiss", job, text::CLOSE, cx, Self::dismiss));
        parts
    }

    fn job(&self, job: &Job, cx: &mut Context<Self>) -> AnyElement {
        let theme = Theme::of(cx);
        let (line, color, parts) = match &job.state {
            State::Running | State::Asking { .. } => {
                (text::job(&job.request), theme.text, self.progress(job, cx))
            }
            State::Ended(summary) => {
                let color = if summary.failed.is_empty() && summary.erased == 0 {
                    theme.text
                } else {
                    theme.error
                };
                (
                    text::ended(&job.request, summary),
                    color,
                    self.outcome(job, summary, cx),
                )
            }
            State::Broken => {
                let parts = vec![
                    self.act("retry", job, text::RETRY, cx, Self::retry),
                    self.act("dismiss", job, text::CLOSE, cx, Self::dismiss),
                ];
                (text::not_started(&job.request), theme.error, parts)
            }
        };
        div()
            .id(("job", job.id))
            .h(px(JOB_HEIGHT))
            .flex_none()
            .flex()
            .items_center()
            .gap_2()
            .px_3()
            .child(
                div()
                    .id(("job line", job.id))
                    .role(Role::Status)
                    .aria_label(line.clone())
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_color(color)
                    .child(line),
            )
            .children(parts)
            .into_any_element()
    }
}

/// The strip below the panes. It takes no room while there is nothing to tell.
impl Render for JobList {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::of(cx);
        let jobs: Vec<_> = self
            .iter()
            .filter(|job| !job.is_quiet())
            .map(|job| self.job(job, cx))
            .collect();
        div()
            .id("jobs")
            .key_context("Jobs")
            .flex_none()
            .w_full()
            .max_h(px(JOBS_SHOWN * JOB_HEIGHT))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .bg(theme.bar)
            .when(!jobs.is_empty(), |strip| {
                strip
                    .role(Role::Group)
                    .aria_label(text::JOBS)
                    .border_t_1()
                    .border_color(theme.border)
            })
            .children(jobs)
    }
}

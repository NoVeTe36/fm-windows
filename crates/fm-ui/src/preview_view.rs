use std::ops::Range;
use std::sync::Arc;

use gpui::{
    AnyElement, Context, ImageSource, ListHorizontalSizingBehavior, ObjectFit, Render, Role,
    Window, div, img, prelude::*, px, relative, uniform_list,
};

use crate::browser_view::ICONS;
use crate::preview::{Content, LARGE_ICON, LINE_HEIGHT, Over, PART, PreviewView, Text};
use crate::text;
use crate::theme::Theme;

const ICON_CLOSE: &str = "\u{E8BB}";

/// Part of every Windows, with all the letters of Vietnamese.
const MONOSPACE: &str = "Consolas";

impl PreviewView {
    fn lines(&self, content: &Arc<Text>) -> AnyElement {
        let lines = Arc::clone(content);
        let rows = move |range: Range<usize>, _: &mut Window, _: &mut gpui::App| {
            let shown = lines.file.lines.get(range).unwrap_or_default();
            let row = |line: &String| {
                div()
                    .h(px(LINE_HEIGHT))
                    .px_4()
                    .whitespace_nowrap()
                    .child(line.clone())
            };
            shown.iter().map(row).collect::<Vec<_>>()
        };
        div()
            .id("preview text")
            .role(Role::Document)
            .aria_label(text::PREVIEW_TEXT)
            .size_full()
            .py_2()
            .font_family(MONOSPACE)
            .text_size(px(13.0))
            .line_height(px(LINE_HEIGHT))
            .child(
                uniform_list("lines", content.file.lines.len(), rows)
                    .with_width_from_item(Some(content.widest))
                    .with_horizontal_sizing_behavior(ListHorizontalSizingBehavior::Unconstrained)
                    .track_scroll(&self.scroll)
                    .size_full(),
            )
            .into_any_element()
    }

    /// The icon with a line below it.
    fn card(&self, line: String, theme: &Theme) -> AnyElement {
        let icon = match &self.icon {
            Some(icon) => img(ImageSource::Render(Arc::clone(icon)))
                .size(px(LARGE_ICON))
                .into_any_element(),
            None => div()
                .font_family(ICONS)
                .text_size(px(LARGE_ICON * 0.75))
                .line_height(px(LARGE_ICON))
                .text_color(theme.muted)
                .child(self.about.symbol)
                .into_any_element(),
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap_4()
            .p_4()
            .child(icon)
            .child(message(line, theme))
            .into_any_element()
    }
}

fn message(line: String, theme: &Theme) -> impl IntoElement {
    div()
        .id("preview message")
        .role(Role::Status)
        .aria_label(line.clone())
        .text_color(theme.muted)
        .child(line)
}

impl Render for PreviewView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::of(cx);
        let mut facts = self.about.facts.clone();
        let content = match &self.content {
            Content::Reading { is_slow: false } => div().into_any_element(),
            Content::Reading { is_slow: true } => {
                self.card(text::PREVIEW_READING.to_owned(), &theme)
            }
            Content::Text(content) if content.file.lines.is_empty() => {
                self.card(text::PREVIEW_EMPTY.to_owned(), &theme)
            }
            Content::Text(content) => {
                if content.file.is_cut {
                    facts = format!("{facts} · {}", text::PREVIEW_CUT);
                }
                self.lines(content)
            }
            Content::Picture { image, original } => {
                facts = format!("{facts} · {}", text::pixels(*original));
                // An image by itself says nothing to a screen reader.
                div()
                    .id("preview picture")
                    .role(Role::Image)
                    .aria_label(text::PREVIEW_PICTURE)
                    .size_full()
                    .child(
                        img(ImageSource::Render(Arc::clone(image)))
                            .size_full()
                            .object_fit(ObjectFit::ScaleDown),
                    )
                    .into_any_element()
            }
            Content::Nothing(reason) => {
                let reason = reason.map(text::no_preview);
                self.card(reason.unwrap_or_default(), &theme)
            }
        };
        let close = div()
            .id("close preview")
            .role(Role::Button)
            .aria_label(text::CLOSE)
            .flex_none()
            .size(px(28.0))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(4.0))
            .font_family(ICONS)
            .text_size(px(10.0))
            .hover(|button| button.bg(theme.hovered))
            .on_click(cx.listener(|_, _, _, cx| cx.emit(Over)))
            .child(ICON_CLOSE);
        let heading = div()
            .flex_none()
            .flex()
            .items_center()
            .gap_3()
            .px_4()
            .py_2()
            .bg(theme.bar)
            .border_b_1()
            .border_color(theme.border)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(div().truncate().child(self.about.name.clone()))
                    .child(
                        div()
                            .truncate()
                            .text_size(px(12.0))
                            .text_color(theme.muted)
                            .child(facts.clone()),
                    ),
            )
            .child(close);
        // Only the box itself takes the mouse. The list around it stays in reach.
        div()
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .child(
                div()
                    .id("preview")
                    .role(Role::Dialog)
                    .aria_label(text::preview(&self.about.name))
                    .aria_description(facts)
                    .occlude()
                    .w(relative(PART))
                    .h(relative(PART))
                    .flex()
                    .flex_col()
                    .overflow_hidden()
                    .rounded(px(8.0))
                    .border_1()
                    .border_color(theme.border)
                    .bg(theme.background)
                    .shadow_lg()
                    .child(heading)
                    .child(div().flex_1().min_h_0().w_full().child(content)),
            )
    }
}

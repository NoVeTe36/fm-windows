use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::Result;
use gpui::{
    App, Bounds, Context, Entity, ExternalPaths, FocusHandle, Focusable, KeyBinding, MouseButton,
    MouseDownEvent, MouseMoveEvent, Pixels, Point, Render, Role, ScrollStrategy, SharedString,
    Task, UniformListScrollHandle, Window, WindowBounds, WindowOptions, actions, div, point,
    prelude::*, px, rgb, size, uniform_list,
};

use crate::drag::drag_files;
use crate::frames::{FrameLog, there_and_back};
use crate::input::{self, Changed, TextInput};
use crate::options::Options;
use crate::rows::Rows;

const ROW_HEIGHT: f32 = 28.0;
const ROW_COUNT: usize = 100_000;
/// How far the mouse moves before a press becomes a drag.
const DRAG_DISTANCE: f64 = 4.0;
/// Startup work must not count as a slow frame.
const SETTLE: Duration = Duration::from_secs(2);

actions!(
    list,
    [
        Up,
        Down,
        PageUp,
        PageDown,
        First,
        Last,
        FocusList,
        FocusFilter
    ]
);

struct ListApp {
    rows: Arc<Rows>,
    /// Which rows are shown, in display order.
    order: Vec<u32>,
    selected: usize,
    scroll: UniformListScrollHandle,
    focus: FocusHandle,
    filter: Entity<TextInput>,
    /// Replaced, and so cancelled, by the next change of the filter.
    filtering: Task<()>,
    /// Row and place of a press that may become a drag.
    pressed: Option<(usize, Point<Pixels>)>,
    status: SharedString,
}

impl ListApp {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        let filter = cx.new(|cx| TextInput::new("Filter by name", cx));
        cx.subscribe(&filter, |this, _, _: &Changed, cx| this.refilter(cx))
            .detach();
        Self {
            rows: Arc::new(Rows::generate(ROW_COUNT, 1)),
            order: (0..ROW_COUNT as u32).collect(),
            selected: 0,
            scroll: UniformListScrollHandle::new(),
            focus,
            filter,
            filtering: Task::ready(()),
            pressed: None,
            status: "Drag a row to Explorer, or files from Explorer to here".into(),
        }
    }

    fn refilter(&mut self, cx: &mut Context<Self>) {
        let rows = self.rows.clone();
        let needle = self.filter.read(cx).text();
        let search = cx.background_spawn(async move { rows.filter(&needle) });
        self.filtering = cx.spawn(async move |this, cx| {
            let order = search.await;
            // Fails only when the window is gone.
            let _ = this.update(cx, |this, cx| {
                this.status = format!("{} of {} rows", order.len(), this.rows.len()).into();
                this.order = order;
                this.select(0, cx);
            });
        });
    }

    /// Copies the row's name to a small file of our own and drags that.
    fn start_drag(&mut self, position: usize, cx: &mut Context<Self>) {
        let ix = self.order[position];
        cx.spawn(async move |this, cx| {
            let file = cx.background_spawn(async move { make_drag_file(ix) }).await;
            let status = match file {
                Ok(path) => match drag_files(std::slice::from_ref(&path)) {
                    Ok(effect) => format!("Dragged {}: {effect:?}", path.display()),
                    Err(error) => format!("Drag failed: {error}"),
                },
                Err(error) => format!("Cannot make a file to drag: {error}"),
            };
            let _ = this.update(cx, |this, cx| {
                this.status = status.into();
                cx.notify();
            });
        })
        .detach();
    }

    fn select(&mut self, ix: usize, cx: &mut Context<Self>) {
        self.selected = ix.min(self.order.len().saturating_sub(1));
        self.scroll
            .scroll_to_item(self.selected, ScrollStrategy::Nearest);
        cx.notify();
    }

    fn page(&self) -> usize {
        let height = self.scroll.0.borrow().base_handle.bounds().size.height;
        ((height / px(ROW_HEIGHT)) as usize)
            .saturating_sub(1)
            .max(1)
    }

    fn row(&self, position: usize, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let ix = self.order[position] as usize;
        let selected = position == self.selected;
        let name = self.rows.display_name(ix);
        let cell = |width: f32, text: String| div().w(px(width)).flex_none().child(text);
        div()
            .id(position)
            .role(Role::ListItem)
            .aria_label(format!("{name}, {} of {}", position + 1, self.order.len()))
            .aria_position_in_set(position + 1)
            .aria_size_of_set(self.order.len())
            .aria_selected(selected)
            .h(px(ROW_HEIGHT))
            .w_full()
            .flex()
            .items_center()
            .px_3()
            .when(selected, |row| row.bg(rgb(0xcce4f7)))
            .when(!selected, |row| row.hover(|row| row.bg(rgb(0xf0f0f0))))
            .on_click(cx.listener(move |this, _, window, cx| {
                window.focus(&this.focus, cx);
                this.select(position, cx);
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, event: &MouseDownEvent, _, _| {
                    this.pressed = Some((position, event.position));
                }),
            )
            .child(div().flex_1().truncate().child(name))
            .child(cell(110.0, self.rows.display_date(ix)))
            .child(cell(70.0, self.rows.display_kind(ix)))
            .child(cell(110.0, self.rows.display_size(ix)))
    }
}

impl Render for ListApp {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let list = uniform_list(
            "rows",
            self.order.len(),
            cx.processor(|this, range: std::ops::Range<usize>, _window, cx| {
                range
                    .map(|position| this.row(position, cx))
                    .collect::<Vec<_>>()
            }),
        )
        .track_scroll(&self.scroll)
        .size_full();

        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(0xffffff))
            .text_color(rgb(0x1b1b1b))
            .font_family("Segoe UI")
            .text_size(px(14.0))
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _, cx| {
                if event.pressed_button != Some(MouseButton::Left) {
                    this.pressed = None;
                } else if let Some((position, start)) = this.pressed
                    && (event.position - start).magnitude() > DRAG_DISTANCE
                {
                    this.pressed = None;
                    this.start_drag(position, cx);
                }
            }))
            .on_drop(cx.listener(|this, paths: &ExternalPaths, _, cx| {
                let paths: Vec<_> = paths
                    .paths()
                    .iter()
                    .map(|p| p.display().to_string())
                    .collect();
                this.status = format!("Dropped here: {}", paths.join(", ")).into();
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &FocusList, window, cx| {
                window.focus(&this.focus, cx);
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &FocusFilter, window, cx| {
                window.focus(&this.filter.focus_handle(cx), cx);
                cx.notify();
            }))
            .child(div().p_2().child(self.filter.clone()))
            .child(
                div()
                    .id("list")
                    .role(Role::List)
                    .aria_label("Files")
                    .key_context("List")
                    .track_focus(&self.focus)
                    .on_action(cx.listener(|this, _: &Up, _, cx| {
                        this.select(this.selected.saturating_sub(1), cx)
                    }))
                    .on_action(
                        cx.listener(|this, _: &Down, _, cx| this.select(this.selected + 1, cx)),
                    )
                    .on_action(cx.listener(|this, _: &PageUp, _, cx| {
                        this.select(this.selected.saturating_sub(this.page()), cx)
                    }))
                    .on_action(cx.listener(|this, _: &PageDown, _, cx| {
                        this.select(this.selected + this.page(), cx)
                    }))
                    .on_action(cx.listener(|this, _: &First, _, cx| this.select(0, cx)))
                    .on_action(cx.listener(|this, _: &Last, _, cx| this.select(usize::MAX, cx)))
                    .flex_1()
                    .min_h_0()
                    .child(list),
            )
            .child(
                div()
                    .px_3()
                    .py_1()
                    .bg(rgb(0xf3f3f3))
                    .child(self.status.clone()),
            )
    }
}

fn drag_folder() -> PathBuf {
    std::env::temp_dir().join(format!("fm-spike-{}", std::process::id()))
}

fn make_drag_file(ix: u32) -> std::io::Result<PathBuf> {
    let folder = drag_folder();
    std::fs::create_dir_all(&folder)?;
    let path = folder.join(format!("fm-spike-row-{ix}.txt"));
    std::fs::write(
        &path,
        format!("Made by the GPUI spike for row {ix}. Safe to delete.\n"),
    )?;
    Ok(path)
}

/// Scrolls to the end and back, one step per frame, then writes the log and quits.
struct AutoScroll {
    scroll: UniformListScrollHandle,
    started: Instant,
    length: Duration,
    log: FrameLog,
    out: Option<PathBuf>,
}

impl AutoScroll {
    fn step(mut self, window: &mut Window, cx: &mut App) {
        let now = Instant::now();
        self.log.tick(now);
        let progress = now.duration_since(self.started).as_secs_f64() / self.length.as_secs_f64();
        if progress >= 1.0 {
            if let Some(out) = &self.out
                && let Err(error) = std::fs::write(out, self.log.to_csv())
            {
                eprintln!("cannot write {}: {error}", out.display());
            }
            cx.quit();
            return;
        }
        let handle = self.scroll.0.borrow().base_handle.clone();
        let end = handle.max_offset().y;
        handle.set_offset(point(px(0.0), -end * there_and_back(progress) as f32));
        window.refresh();
        window.on_next_frame(|window, cx| self.step(window, cx));
    }
}

fn start_autoscroll(
    view: &ListApp,
    length: Duration,
    out: Option<PathBuf>,
    window: &mut Window,
    cx: &mut Context<ListApp>,
) -> Task<()> {
    let scroll = view.scroll.clone();
    cx.spawn_in(window, async move |_, cx| {
        cx.background_executor().timer(SETTLE).await;
        cx.on_next_frame(move |window, cx| {
            let run = AutoScroll {
                scroll,
                started: Instant::now(),
                length,
                log: FrameLog::default(),
                out,
            };
            run.step(window, cx);
        });
    })
}

pub fn run(options: Options) -> Result<()> {
    anyhow::ensure!(
        options.frames.is_none() || options.autoscroll.is_some(),
        "--frames needs --autoscroll"
    );
    gpui_platform::application().run(move |cx: &mut App| {
        cx.bind_keys([
            KeyBinding::new("up", Up, Some("List")),
            KeyBinding::new("down", Down, Some("List")),
            KeyBinding::new("pageup", PageUp, Some("List")),
            KeyBinding::new("pagedown", PageDown, Some("List")),
            KeyBinding::new("home", First, Some("List")),
            KeyBinding::new("end", Last, Some("List")),
            KeyBinding::new("down", FocusList, Some("TextInput")),
            KeyBinding::new("enter", FocusList, Some("TextInput")),
            KeyBinding::new("ctrl-f", FocusFilter, Some("List")),
        ]);
        input::bind_keys(cx);
        cx.on_window_closed(|cx, _| cx.quit()).detach();
        cx.on_app_quit(|_| async {
            // Only ever holds the files made by `make_drag_file`.
            let _ = std::fs::remove_dir_all(drag_folder());
        })
        .detach();
        let bounds = Bounds::centered(None, size(px(900.0), px(640.0)), cx);
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                ..Default::default()
            },
            move |window, cx| {
                window.set_window_title("fm spike: GPUI");
                cx.new(|cx| {
                    let view = ListApp::new(window, cx);
                    if let Some(length) = options.autoscroll {
                        start_autoscroll(&view, length, options.frames, window, cx).detach();
                    }
                    view
                })
            },
        )
        .detach_and_log_err(cx);
        cx.activate(true);
    });
    Ok(())
}

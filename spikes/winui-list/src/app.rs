use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use windows_ui::*;

use crate::frames::{FrameLog, there_and_back};
use crate::options::Options;
use crate::rows::Rows;

const ROW_HEIGHT: f32 = 28.0;
const ROW_COUNT: usize = 100_000;
/// Startup work must not count as a slow frame.
const SETTLE: Duration = Duration::from_secs(2);
const LIST: &str = "list";
const FILTER: &str = "filter";

/// Scrolls to the end and back, one step per frame, then writes the log and quits.
struct AutoScroll {
    started: Option<Instant>,
    length: Duration,
    log: FrameLog,
    out: Option<PathBuf>,
}

struct ListApp {
    rows: Arc<Rows>,
    /// Which rows are shown, in display order.
    order: Vec<u32>,
    selected: usize,
    filter: String,
    /// Replaced, and so cancelled, by the next change of the filter.
    filtering: Option<Task>,
    columns: TableColumns,
    status: String,
    autoscroll: Option<AutoScroll>,
    /// Whether the time before the measurement has passed.
    scrolling: bool,
}

#[derive(Clone)]
enum Message {
    Filter(String),
    Filtered(Vec<u32>),
    Select(usize),
    FocusFilter,
    StartScroll,
    Frame(Instant),
}

impl ListApp {
    fn new(options: Options) -> Self {
        Self {
            rows: Arc::new(Rows::generate(ROW_COUNT, 1)),
            order: (0..ROW_COUNT as u32).collect(),
            selected: 0,
            filter: String::new(),
            filtering: None,
            columns: TableColumns::new([
                table_column("Name", ColumnWidth::Fill(1.0)),
                table_column("Date", ColumnWidth::Fixed(110.0)),
                table_column("Type", ColumnWidth::Fixed(70.0)),
                table_column("Size", ColumnWidth::Fixed(110.0)),
            ]),
            status: format!("{ROW_COUNT} rows"),
            autoscroll: options.autoscroll.map(|length| AutoScroll {
                started: None,
                length,
                log: FrameLog::default(),
                out: options.frames,
            }),
            scrolling: false,
        }
    }

    fn scroll_step(&mut self, now: Instant, cx: &mut Context<Self>) {
        let Some(run) = &mut self.autoscroll else {
            return;
        };
        run.log.tick(now);
        let started = *run.started.get_or_insert(now);
        let progress = now.duration_since(started).as_secs_f64() / run.length.as_secs_f64();
        if progress >= 1.0 {
            if let Some(out) = &run.out
                && let Err(error) = std::fs::write(out, run.log.to_csv())
            {
                eprintln!("cannot write {}: {error}", out.display());
            }
            cx.exit();
            return;
        }
        // The crate has no call to set a scroll offset; a list follows its selected row.
        let last = self.order.len().saturating_sub(1);
        self.selected = (last as f64 * there_and_back(progress)) as usize;
        cx.reveal(LIST);
    }
}

impl Component for ListApp {
    type Message = Message;

    fn start(&mut self, cx: &mut Context<Self>) {
        cx.focus(LIST);
        if self.autoscroll.is_some() {
            let settle = cx.timer(SETTLE);
            cx.spawn(async move {
                settle.await;
                Message::StartScroll
            })
            .detach();
        }
    }

    fn update(&mut self, message: Message, cx: &mut Context<Self>) {
        match message {
            Message::Filter(text) => {
                self.filter = text.clone();
                let rows = self.rows.clone();
                let search = background(move || rows.filter(&text));
                self.filtering = Some(cx.spawn(async move { Message::Filtered(search.await) }));
            }
            Message::Filtered(order) => {
                self.status = format!("{} of {} rows", order.len(), self.rows.len());
                self.order = order;
                self.selected = 0;
                cx.reveal(LIST);
            }
            Message::Select(position) => self.selected = position,
            Message::FocusFilter => cx.focus(FILTER),
            Message::StartScroll => self.scrolling = true,
            Message::Frame(now) => self.scroll_step(now, cx),
        }
    }

    fn view(&self, cx: &mut ViewContext<Self>) -> Element {
        let rows = cx
            .list(self.order.len(), ROW_HEIGHT, |app: &Self, position, _| {
                let ix = app.order[position] as usize;
                app.columns
                    .row([
                        label(app.rows.display_name(ix)).ellipsis(),
                        label(app.rows.display_date(ix)),
                        label(app.rows.display_kind(ix)),
                        label(app.rows.display_size(ix)),
                    ])
                    .key(ix)
                    .into()
            })
            .selected((!self.order.is_empty()).then_some(self.selected))
            .on_select(cx.callback(Message::Select))
            .id(LIST)
            .name("Files");
        let mut footer = row()
            .padding(4.0)
            .child(label(self.status.clone()).width(Length::Fill(1.0)));
        if self.scrolling {
            // Runs once per painted frame and asks for the next one.
            let frame = cx.callback(Message::Frame);
            footer = footer.child(
                drawing(move |draw| {
                    frame.call(Instant::now());
                    draw.request_frame();
                })
                .width(Length::Fixed(1.0))
                .height(Length::Fixed(1.0)),
            );
        }
        column()
            .on_key(
                Shortcut::new(VirtualKey::Letter(b'F')).ctrl(),
                cx.message(Message::FocusFilter),
            )
            .child(
                row().padding(8.0).child(
                    text_field(self.filter.as_str())
                        .id(FILTER)
                        .placeholder("Filter by name")
                        .width(Length::Fill(1.0))
                        .on_change(cx.callback(Message::Filter)),
                ),
            )
            .child(
                table(&self.columns, rows)
                    .width(Length::Fill(1.0))
                    .height(Length::Fill(1.0)),
            )
            .child(footer)
            .into()
    }
}

pub fn run(options: Options) -> anyhow::Result<()> {
    anyhow::ensure!(
        options.frames.is_none() || options.autoscroll.is_some(),
        "--frames needs --autoscroll"
    );
    Application::new("fm spike: windows-ui")
        .size(900.0, 640.0)
        .run(ListApp::new(options))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows_ui::testing::{Harness, Query};

    const TIMEOUT: Duration = Duration::from_secs(10);

    fn row(app: &ListApp, position: usize) -> String {
        app.rows.display_name(app.order[position] as usize)
    }

    #[test]
    fn typing_in_the_filter_keeps_only_matching_rows() {
        let mut harness = Harness::new(ListApp::new(Options::default()));
        harness.click(Query::role(Role::Edit));
        harness.type_text("pdf");
        harness.wait_until(TIMEOUT, |app| app.order.len() < ROW_COUNT);
        let first = row(&harness.component(), 0);
        assert!(first.ends_with(".pdf"));
        assert!(harness.find(Query::name(&first)).is_visible());
    }

    #[test]
    fn autoscroll_shows_the_last_row_half_way() {
        let length = Duration::from_secs(4);
        let mut harness = Harness::new(ListApp::new(Options {
            autoscroll: Some(length),
            frames: None,
        }));
        let last = row(&harness.component(), ROW_COUNT - 1);
        assert!(harness.try_find(Query::name(&last)).is_none());
        let start = Instant::now();
        harness.send(Message::Frame(start));
        harness.send(Message::Frame(start + length / 2));
        assert!(harness.find(Query::name(&last)).is_visible());
    }
}

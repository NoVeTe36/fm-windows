//! Every word a person reads in the window.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::Duration;

use fm_core::{DriveKind, Entry, NameError, SortBy};
use fm_engine::ops::{Facts, Failure, Kind, OpError, Progress, Question, Reply, Request, Summary};
use fm_engine::{ClipError, FindSummary, ListError, OpenError, PreviewError, Tool, ToolError};

use crate::browser::{Notice, Searched, Status};

pub const DRIVES: &str = "PC này";
pub const NETWORK: &str = "Mạng";
pub const LINUX: &str = "Linux";
pub const MENU: &str = "Menu";
pub const NEW: &str = "Mới";
pub const SORT: &str = "Sắp xếp";
pub const VIEW: &str = "Xem";
pub const MORE: &str = "Lệnh khác";
pub const HIDDEN_PARTS: &str = "Các thư mục phía trên";
pub const PLACES: &str = "Các nơi hay mở";
pub const MINIMIZE: &str = "Thu nhỏ cửa sổ";
pub const MAXIMIZE: &str = "Phóng to cửa sổ";
pub const RESTORE: &str = "Thu cửa sổ về cỡ cũ";
pub const CLOSE_WINDOW: &str = "Đóng cửa sổ";
pub const ADDRESS: &str = "Địa chỉ";
pub const FILTER: &str = "Lọc theo tên";
pub const SEARCH: &str = "Tìm trong mọi thư mục con";
pub const SEARCH_HINT: &str = "Esc để về thư mục";
pub const SEARCH_HINT_FAR: &str = "Enter để tìm, Esc để về thư mục";
pub const NOTHING_FOUND: &str = "Không tìm thấy tên nào khớp";
pub const FILES: &str = "Danh sách file";
pub const BACK: &str = "Lùi";
pub const FORWARD: &str = "Tới";
pub const UP: &str = "Lên thư mục cha";
pub const EMPTY: &str = "Thư mục trống";
pub const TABS: &str = "Các tab";
pub const NEW_TAB: &str = "Mở tab mới";
pub const DIVIDER: &str = "Vạch chia hai khung";
pub const NO_MATCH: &str = "Không có tên nào khớp";
pub const COPY_ACROSS: &str = "Chép sang khung kia";
pub const MOVE_ACROSS: &str = "Chuyển sang khung kia";
pub const NEW_FOLDER: &str = "Tên thư mục mới";
/// What a new folder is called unless a person says something else.
pub const NEW_FOLDER_NAME: &str = "Thư mục mới";
pub const NAMING_HINT: &str = "Enter để xong, Esc để thôi";
pub const JOBS: &str = "Các tác vụ";
pub const PAUSE: &str = "Tạm dừng";
pub const RESUME: &str = "Chạy tiếp";
pub const STOP: &str = "Hủy";
pub const CLOSE: &str = "Đóng";
pub const SHOW_ERRORS: &str = "Xem lỗi";
pub const RETRY: &str = "Thử lại mục lỗi";
pub const PREVIEW_PANE: &str = "Khung xem trước";
pub const PREVIEW_CHOOSE: &str = "Chọn một tệp để xem trước";
pub const PREVIEW_DIVIDER: &str = "Độ rộng của khung xem trước";
pub const CLOSE_PREVIEW_PANE: &str = "Đóng khung xem trước";
pub const PREVIEW_READING: &str = "Đang đọc…";
pub const PREVIEW_EMPTY: &str = "Tệp rỗng";
pub const PREVIEW_CUT: &str = "Chỉ hiện phần đầu của tệp";
pub const PREVIEW_TEXT: &str = "Nội dung văn bản";
pub const PREVIEW_PAGE: &str = "Trang đầu";
pub const PREVIEW_PICTURE: &str = "Hình ảnh";
pub const MOVIE: &str = "Video";
pub const MOVIE_PLAY: &str = "Phát";
pub const MOVIE_PAUSE: &str = "Tạm dừng";
pub const MOVIE_MUTE: &str = "Tắt tiếng";
pub const MOVIE_UNMUTE: &str = "Bật tiếng";
pub const MOVIE_LINE: &str = "Vị trí trong video";
pub const FOR_ALL: &str = "Làm vậy với mọi trường hợp giống thế này trong tác vụ";

pub fn close_tab(name: &str) -> String {
    format!("Đóng tab {name}")
}

pub fn fold(name: &str, is_open: bool) -> String {
    let what = if is_open { "Thu gọn" } else { "Mở rộng" };
    format!("{what} {name}")
}

pub fn column(by: SortBy) -> &'static str {
    match by {
        SortBy::Name => "Tên",
        SortBy::Modified => "Ngày sửa",
        SortBy::Kind => "Loại",
        SortBy::Size => "Kích thước",
        SortBy::Folder => "Thư mục",
    }
}

pub fn kind(entry: &Entry<'_>) -> String {
    if let Some(drive) = entry.drive() {
        return match drive {
            DriveKind::Fixed => "Ổ trong máy",
            DriveKind::Removable => "Ổ tháo rời",
            DriveKind::Network => "Ổ mạng",
            DriveKind::Optical => "Ổ đĩa quang",
            DriveKind::Other => "Ổ khác",
        }
        .to_owned();
    }
    if entry.is_folder() {
        return "Thư mục".to_owned();
    }
    let extension = entry.extension();
    if extension.is_empty() {
        "Tệp".to_owned()
    } else {
        String::from_utf16_lossy(extension).to_uppercase()
    }
}

/// What sets an entry apart from an ordinary one, for people who cannot see its mark.
pub fn mark(entry: &Entry<'_>) -> Option<&'static str> {
    if entry.is_link() {
        Some("liên kết")
    } else if entry.is_cloud_only() {
        Some("chỉ có trên đám mây")
    } else {
        None
    }
}

/// A size in the largest unit that leaves at least 1, with three digits or so.
pub fn size(bytes: u64) -> String {
    if bytes < 1024 {
        return format!("{} B", count(bytes));
    }
    let mut value = bytes as f64;
    let mut unit = "B";
    for next in ["KB", "MB", "GB", "TB"] {
        // What would be written as 1024 belongs to the next unit.
        if value < 1023.5 {
            break;
        }
        value /= 1024.0;
        unit = next;
    }
    if value >= 99.95 {
        return format!("{} {unit}", count(value.round() as u64));
    }
    let text = format!("{value:.1}").replace('.', ",");
    format!("{} {unit}", text.strip_suffix(",0").unwrap_or(&text))
}

/// A number with its digits in groups of three.
pub fn count(number: u64) -> String {
    let digits = number.to_string();
    let mut text = String::new();
    for (ix, digit) in digits.chars().enumerate() {
        if ix > 0 && (digits.len() - ix).is_multiple_of(3) {
            text.push('.');
        }
        text.push(digit);
    }
    text
}

pub fn preview(name: &str) -> String {
    format!("Xem trước {name}")
}

/// Width and height of a picture.
pub fn pixels((width, height): (u32, u32)) -> String {
    format!("{} × {}", count(width.into()), count(height.into()))
}

/// A place in a movie, or its length.
pub fn clock(time: Duration) -> String {
    let seconds = time.as_secs();
    let (hours, minutes, seconds) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    if hours > 0 {
        format!("{hours}:{minutes:02}:{seconds:02}")
    } else {
        format!("{minutes}:{seconds:02}")
    }
}

/// Which part of a document a preview shows.
pub fn first_page(pages: u32) -> String {
    match pages {
        1 => "1 trang".to_owned(),
        _ => format!("Trang 1 trong {}", count(pages.into())),
    }
}

/// Why a file shows nothing but the facts about it.
pub fn no_preview(error: PreviewError) -> String {
    match error {
        PreviewError::NotFound => "Tệp này không còn ở đó",
        PreviewError::AccessDenied => "Bạn không có quyền đọc tệp này",
        PreviewError::InUse => "Một chương trình khác đang giữ tệp này",
        PreviewError::OnlineOnly => "Tệp chỉ có trên đám mây. Nhấn Enter để tải về và mở",
        PreviewError::TooLarge => "Tệp quá lớn để xem trước. Nhấn Enter để mở",
        PreviewError::Damaged => "Nội dung tệp bị hỏng",
        PreviewError::TooSlow => "Tệp này đọc quá lâu. Nhấn Enter để mở",
        PreviewError::Locked => "Tệp được khóa bằng mật khẩu. Nhấn Enter để mở",
        PreviewError::NotSupported => "Loại này không xem trước được. Nhấn Enter để mở",
        PreviewError::NoDecoder => {
            "Windows trên máy này không giải mã được video này. Nhấn Enter để mở bằng app khác"
        }
        PreviewError::Stopped => "",
        PreviewError::Other { code } => {
            return format!("Không đọc được tệp này (lỗi {code})");
        }
    }
    .to_owned()
}

/// How many entries there are and how many of them the list shows.
#[derive(Clone, Copy, Debug)]
pub struct Counts {
    pub shown: usize,
    pub total: usize,
    pub hidden: usize,
    pub is_filtered: bool,
    /// How many are chosen, and their size when that is known.
    pub chosen: (usize, Option<u64>),
}

pub fn status(status: Status, counts: Counts) -> String {
    let mut text = match status {
        Status::Loading => "Đang đọc, ".to_owned(),
        Status::Slow => return "Ổ đĩa hoặc máy chủ chưa trả lời, vẫn đang chờ".to_owned(),
        Status::Ready => String::new(),
        Status::Failed(_) if counts.total == 0 => return String::new(),
        Status::Failed(_) => "Đọc chưa hết, ".to_owned(),
        Status::Outdated(ListError::Unreachable) => "Mất kết nối, danh sách cũ, ".to_owned(),
        Status::Outdated(_) => "Không đọc lại được, danh sách cũ, ".to_owned(),
    };
    if counts.is_filtered {
        text.push_str(&format!("{} trong ", count(counts.shown as u64)));
    }
    text.push_str(&count((counts.total - counts.hidden) as u64));
    text.push_str(" mục");
    if counts.hidden > 0 {
        text.push_str(&format!(", {} mục đang ẩn", count(counts.hidden as u64)));
    }
    push_chosen(&mut text, counts.chosen);
    text
}

fn push_chosen(text: &mut String, chosen: (usize, Option<u64>)) {
    match chosen {
        (0, _) => {}
        (chosen, None) => text.push_str(&format!(", đã chọn {}", count(chosen as u64))),
        (chosen, Some(bytes)) => {
            text.push_str(&format!(
                ", đã chọn {}, {}",
                count(chosen as u64),
                size(bytes)
            ));
        }
    }
}

/// Where something was found, behind its name.
pub fn found_in(folder: &str) -> String {
    format!(", trong {folder}")
}

/// How far a search is, or what became of it.
pub fn search_status(status: Status, counts: Counts, searched: Searched) -> String {
    let found = |shown: usize| format!("{} kết quả", count(shown as u64));
    let mut text = match status {
        Status::Loading => format!(
            "Đang tìm: {}, đã xem {} thư mục",
            found(counts.total),
            count(searched.folders)
        ),
        Status::Slow => return "Ổ đĩa hoặc máy chủ chưa trả lời, vẫn đang chờ".to_owned(),
        Status::Failed(_) if counts.total == 0 => return String::new(),
        _ if counts.is_filtered => {
            format!(
                "{} trong {}",
                count(counts.shown as u64),
                found(counts.total)
            )
        }
        _ => found(counts.total),
    };
    if status == Status::Ready {
        let FindSummary {
            unread,
            online_only,
            is_cut,
        } = searched.left_out;
        if is_cut {
            text.push_str(" đầu tiên, còn nữa, hãy gõ thêm chữ");
        }
        if unread > 0 {
            text.push_str(&format!(", không đọc được {} thư mục", count(unread)));
        }
        if online_only > 0 {
            text.push_str(&format!(
                ", bỏ qua {} thư mục chỉ có trên đám mây",
                count(online_only)
            ));
        }
    }
    push_chosen(&mut text, counts.chosen);
    text
}

pub fn list_error(error: ListError) -> String {
    match error {
        ListError::NotFound => "Thư mục này không tồn tại hoặc đã bị xóa".to_owned(),
        ListError::AccessDenied => "Bạn không có quyền mở thư mục này".to_owned(),
        ListError::NotAFolder => "Đường dẫn này không phải thư mục".to_owned(),
        ListError::Unreachable => "Ổ đĩa hoặc máy chủ không trả lời".to_owned(),
        ListError::Other { code } => format!("Không đọc được thư mục, Windows báo lỗi {code}"),
    }
}

pub fn notice(notice: &Notice) -> String {
    match notice {
        Notice::NotAPath => {
            r"Hãy gõ đường dẫn đầy đủ, ví dụ C:\Users hoặc \\máy-chủ\thư-mục".to_owned()
        }
        Notice::CannotOpen { name, error } => {
            let reason = match error {
                OpenError::NotFound => "file không còn ở đó".to_owned(),
                OpenError::AccessDenied => "bạn không có quyền".to_owned(),
                OpenError::DeadLink => "không tới được chỗ mà link này trỏ tới".to_owned(),
                OpenError::NoApplication => "chưa có ứng dụng nào cho loại file này".to_owned(),
                OpenError::PathTooLong => {
                    "đường dẫn quá dài, ứng dụng khác không đọc được".to_owned()
                }
                OpenError::Other { code } => format!("Windows báo lỗi {code}"),
            };
            format!("Không mở được {name}: {reason}")
        }
        Notice::NoOtherPane => "Chưa có khung thứ hai. Bấm Ctrl+\\ để mở".to_owned(),
        Notice::Gone { name } => format!("{name} không còn ở đó nên không đổi tên nữa"),
        Notice::NotNamed { name, error } => {
            format!("Không đặt được tên {name}: {}", op_error(*error))
        }
        Notice::NoFolder => "Hãy mở một ổ đĩa trước, trang này không chứa file".to_owned(),
        Notice::InResults => "Đang xem kết quả tìm. Bấm Esc để về thư mục rồi làm lại".to_owned(),
        Notice::NoSearchHere => "Hãy mở một ổ đĩa hoặc thư mục trước rồi mới tìm".to_owned(),
        Notice::CannotUse { tool, error } => {
            let what = match tool {
                Tool::OpenWith => "Không mở được danh sách ứng dụng",
                Tool::Properties => "Không xem được thuộc tính",
                Tool::MoreOptions => "Không mở được menu của Windows",
                Tool::Terminal => "Không mở được Terminal",
                Tool::Unpack(_) => "Không giải nén được",
                Tool::Pack(_) => "Không nén được",
            };
            let reason = match error {
                ToolError::NotFound => "file hoặc thư mục không còn ở đó".to_owned(),
                ToolError::PathTooLong => {
                    "đường dẫn quá dài, ứng dụng khác không đọc được".to_owned()
                }
                ToolError::OddName => {
                    "tên này kết thúc bằng dấu chấm hoặc dấu cách, ứng dụng khác sẽ mở nhầm file"
                        .to_owned()
                }
                ToolError::TooMany => "chọn quá nhiều file cùng lúc".to_owned(),
                ToolError::NotInstalled => "máy không còn WinRAR".to_owned(),
                ToolError::NotAnswering => {
                    "phần mở rộng của một ứng dụng khác không trả lời".to_owned()
                }
                ToolError::Broken => "phần mở rộng của một ứng dụng khác bị lỗi".to_owned(),
                ToolError::Other { code } => format!("Windows báo lỗi {code}"),
            };
            format!("{what}: {reason}")
        }
        Notice::NothingToPaste => "Clipboard không có file nào để dán".to_owned(),
        Notice::Clipboard(error) => match error {
            ClipError::Busy => "Ứng dụng khác đang giữ clipboard, hãy thử lại".to_owned(),
            ClipError::Broken => "Danh sách file trên clipboard bị hỏng".to_owned(),
            ClipError::Other { code } => {
                format!("Không dùng được clipboard, Windows báo lỗi {code}")
            }
        },
    }
}

/// The paths as text for another program, one in each line.
pub fn quoted(paths: &[PathBuf]) -> OsString {
    let mut text = OsString::new();
    for path in paths {
        if !text.is_empty() {
            text.push("\r\n");
        }
        text.push("\"");
        text.push(path);
        text.push("\"");
    }
    text
}

/// The last part of a path, or all of it for a drive.
pub fn name(path: &Path) -> String {
    let name = path.file_name().unwrap_or(path.as_os_str());
    name.to_string_lossy().into_owned()
}

fn items(paths: &[PathBuf]) -> String {
    match paths {
        [one] => name(one),
        many => format!("{} mục", count(many.len() as u64)),
    }
}

/// What a job does.
pub fn job(request: &Request) -> String {
    match request {
        Request::Copy { items: what, to } => {
            format!("Chép {} sang {}", items(what), to.display())
        }
        Request::Move { items: what, to } => {
            format!("Chuyển {} sang {}", items(what), to.display())
        }
        Request::Recycle { items: what } => format!("Bỏ {} vào Thùng rác", items(what)),
        Request::Erase { items: what } => format!("Xóa hẳn {}", items(what)),
        Request::Rename { item, name: to } => {
            format!("Đổi tên {} thành {}", name(item), to.to_string_lossy())
        }
        Request::NewFolder { name, .. } => {
            format!("Tạo thư mục {}", name.to_string_lossy())
        }
    }
}

pub fn not_started(request: &Request) -> String {
    format!("Không chạy được đến cuối: {}", job(request))
}

/// How far a job is: percent, if that can be said, and words.
pub fn progress(progress: &Progress, is_paused: bool, is_stopping: bool) -> (Option<u8>, String) {
    let Progress {
        files_done,
        files,
        bytes_done,
        bytes,
        ..
    } = *progress;
    let (done, all) = if bytes > 0 {
        (bytes_done, bytes)
    } else {
        (files_done, files)
    };
    let percent = (!progress.is_counting && all > 0)
        // At most 100, so it fits.
        .then(|| (u128::from(done.min(all)) * 100 / u128::from(all)) as u8);
    let line = if is_stopping {
        "Đang dừng".to_owned()
    } else if progress.is_waiting {
        "Chờ tác vụ trước".to_owned()
    } else if progress.is_counting {
        format!("Đang đếm, {} file", count(files))
    } else if let Some(percent) = percent {
        let amount = if bytes > 0 {
            format!("{} / {}", size(bytes_done.min(bytes)), size(bytes))
        } else {
            format!("{} / {} mục", count(files_done), count(files))
        };
        format!("{percent}%, {amount}")
    } else {
        "Đang bắt đầu".to_owned()
    };
    if is_paused && !is_stopping {
        return (percent, format!("Đang nghỉ, {line}"));
    }
    (percent, line)
}

/// How a job went.
pub fn ended(request: &Request, summary: &Summary) -> String {
    let number = |number: usize| count(number as u64);
    let done = number(summary.done);
    let mut line = match request {
        _ if summary.done == 0 && summary.is_cancelled => format!("Đã dừng: {}", job(request)),
        _ if summary.done == 0 && summary.failed.is_empty() && summary.skipped > 0 => {
            format!("Không có gì thay đổi: {}", job(request))
        }
        _ if summary.done == 0 && summary.failed.is_empty() => format!("Đã xong: {}", job(request)),
        _ if summary.done == 0 => format!("Không làm được: {}", job(request)),
        Request::Copy { to, .. } => format!("Đã chép {done} mục sang {}", to.display()),
        Request::Move { to, .. } => format!("Đã chuyển {done} mục sang {}", to.display()),
        Request::Recycle { .. } => format!("Đã bỏ {done} mục vào Thùng rác"),
        Request::Erase { .. } => format!("Đã xóa hẳn {done} mục"),
        Request::Rename { .. } | Request::NewFolder { .. } => format!("Đã xong: {}", job(request)),
    };
    if summary.done > 0 && summary.is_cancelled {
        line.push_str(" rồi dừng");
    }
    for (how_many, what) in [
        (summary.failed.len(), "mục lỗi"),
        (summary.skipped, "mục bỏ qua"),
        (summary.erased, "mục đã bị Windows xóa hẳn"),
        (summary.lost_streams, "bản chép thiếu dữ liệu đi kèm"),
        (summary.left_behind.len(), "file tạm còn sót"),
    ] {
        if how_many > 0 {
            line.push_str(&format!(", {} {what}", number(how_many)));
        }
    }
    line
}

pub fn new_name_of(name: &str) -> String {
    format!("Tên mới của {name}")
}

pub fn name_error(error: NameError) -> &'static str {
    match error {
        NameError::Empty => "Hãy gõ một tên",
        NameError::TooLong => "Tên dài quá 255 ký tự",
        NameError::BadCharacter => "Tên không được có các ký tự < > : \" / \\ | ? *",
        NameError::BadEnd => "Tên không được kết thúc bằng dấu chấm hoặc dấu cách",
        NameError::Device => "Windows giữ tên này cho thiết bị",
    }
}

pub fn op_error(error: OpError) -> String {
    match error {
        OpError::NotFound => "không còn ở đó",
        OpError::Exists => "tên này đã có",
        OpError::Changed => "đã bị thay đổi trong lúc làm",
        OpError::AccessDenied => "bạn không có quyền",
        OpError::InUse => "chương trình khác đang dùng",
        OpError::DiskFull => "ổ đĩa đã đầy",
        OpError::Disconnected => "ổ đĩa hoặc máy chủ không trả lời",
        OpError::OtherVolume => "nơi đến nằm trên ổ khác",
        OpError::TooLarge => "file quá lớn đối với ổ đích",
        OpError::NameNotAllowed => "Windows không cho đặt tên này",
        OpError::IntoItself => "không thể đưa thư mục vào chính nó",
        OpError::NotEmpty => "thư mục chưa trống",
        OpError::NotSupported => "ổ đĩa không làm được việc này",
        OpError::Stopped => "đã dừng",
        OpError::Other { code } => return format!("Windows báo lỗi {code}"),
    }
    .to_owned()
}

/// Something to decide, in words.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Prompt {
    pub title: String,
    pub lines: Vec<String>,
    /// The first one is the harmless one.
    pub buttons: Vec<Choice>,
    /// Whether the answer can stand for others like it.
    pub can_repeat: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Choice {
    pub label: &'static str,
    /// Something is gone afterwards.
    pub is_dangerous: bool,
}

impl Choice {
    fn safe(label: &'static str) -> Self {
        Self {
            label,
            is_dangerous: false,
        }
    }

    fn dangerous(label: &'static str) -> Self {
        Self {
            label,
            is_dangerous: true,
        }
    }
}

impl Prompt {
    /// Everything there is to read before deciding.
    pub fn whole(&self) -> String {
        let mut whole = self.title.clone();
        for line in &self.lines {
            whole.push_str(". ");
            whole.push_str(line);
        }
        whole
    }
}

/// One question of a job, with a button for each of its replies.
pub fn question(question: &Question, date: impl Fn(i64) -> String) -> Prompt {
    let (title, lines) = match question {
        Question::SameName {
            from,
            ours,
            to,
            theirs,
        } => {
            let folder = to.parent().unwrap_or(to).display();
            let what = |facts: &Facts| match facts.kind {
                Kind::File => format!("{}, sửa {}", size(facts.size), date(facts.modified)),
                Kind::Folder => "thư mục".to_owned(),
                _ => "liên kết".to_owned(),
            };
            let mut lines = vec![
                format!("Đang có ở đó: {}", what(theirs)),
                format!("Đưa đến từ {}: {}", from.display(), what(ours)),
            ];
            if question.replies().contains(&Reply::Merge) {
                lines.push("Nếu gộp, file trùng tên bên trong được hỏi riêng, trừ khi bạn đã chọn một cách \
                     cho mọi file"
                        .to_owned(),);
            }
            (format!("{} đã có trong {folder}", name(to)), lines)
        }
        Question::LosesStreams { item } => (
            format!("Chuyển {} sẽ làm mất dữ liệu đi kèm", name(item)),
            vec![
                "Bản ở nơi đến không giữ được thông tin mà chương trình lưu kèm. Nội dung chính \
                 vẫn đủ"
                    .to_owned(),
                item.display().to_string(),
            ],
        ),
        Question::Erase {
            items: what,
            instead_of_recycling,
        } => {
            const NAMED: usize = 5;
            let mut lines = Vec::new();
            if *instead_of_recycling {
                lines.push("Thùng rác không nhận được, nên chỉ có thể xóa hẳn".to_owned());
            }
            lines.push("Xóa hẳn rồi thì không lấy lại được".to_owned());
            if what.len() > 1 {
                lines.extend(what.iter().take(NAMED).map(|item| name(item)));
                if what.len() > NAMED {
                    lines.push(more(what.len() - NAMED));
                }
            }
            (format!("Xóa hẳn {}?", items(what)), lines)
        }
        Question::NoSpace { needed, free } => (
            "Nơi đến không đủ chỗ".to_owned(),
            vec![format!(
                "Cần {}, chỉ còn trống {}",
                size(*needed),
                size(*free)
            )],
        ),
        Question::Stuck { at, error } => (
            match error {
                OpError::DiskFull => "Ổ đĩa đã đầy".to_owned(),
                OpError::Disconnected => "Ổ đĩa hoặc máy chủ không trả lời".to_owned(),
                other => format!("Không làm tiếp được: {}", op_error(*other)),
            },
            vec![
                format!("Đang dừng ở {}", at.display()),
                "Khắc phục xong thì bấm Thử lại, tác vụ sẽ làm tiếp từ đây".to_owned(),
            ],
        ),
    };
    Prompt {
        title,
        lines,
        buttons: question
            .replies()
            .iter()
            .map(|&reply| choice(question, reply))
            .collect(),
        can_repeat: question.can_repeat(),
    }
}

fn choice(question: &Question, reply: Reply) -> Choice {
    match (reply, question) {
        (Reply::KeepBoth, _) => Choice::safe("Giữ cả hai"),
        (Reply::Skip, _) => Choice::safe("Bỏ qua"),
        (Reply::Replace, _) => Choice::dangerous("Thay thế"),
        (Reply::Merge, _) => Choice::safe("Gộp"),
        (Reply::Erase, _) => Choice::dangerous("Xóa hẳn"),
        (Reply::GoOn, Question::LosesStreams { .. }) => Choice::dangerous("Vẫn chuyển"),
        (Reply::GoOn, _) => Choice::safe("Vẫn chép"),
        (Reply::Retry, _) => Choice::safe("Thử lại"),
        (Reply::Cancel, Question::Erase { .. }) => Choice::safe("Không xóa"),
        (Reply::Cancel, Question::NoSpace { .. }) => Choice::safe("Không chép"),
        (Reply::Cancel, _) => Choice::safe("Dừng tác vụ"),
    }
}

fn more(how_many: usize) -> String {
    format!("và {} mục khác", count(how_many as u64))
}

/// Before the window closes on running jobs.
pub fn closing(running: usize) -> Prompt {
    Prompt {
        title: format!("Còn {} tác vụ đang chạy", count(running as u64)),
        lines: vec!["Nếu dừng, file dở được dọn đi và file đã xong được giữ lại".to_owned()],
        buttons: vec![Choice::safe("Để chạy tiếp"), Choice::safe("Dừng và đóng")],
        can_repeat: false,
    }
}

/// Everything that went wrong in a job.
pub fn errors(summary: &Summary) -> Prompt {
    /// More than anyone reads, and few enough to draw.
    const SHOWN: usize = 200;
    let failed = summary
        .failed
        .iter()
        .map(|Failure { item, error, .. }| format!("{}: {}", item.display(), op_error(*error)));
    let left = summary.left_behind.iter();
    let left = left.map(|file| format!("File tạm còn sót: {}", file.display()));
    let mut lines: Vec<_> = failed.chain(left).take(SHOWN).collect();
    let total = summary.failed.len() + summary.left_behind.len();
    if total > SHOWN {
        lines.push(more(total - SHOWN));
    }
    Prompt {
        title: format!("{} mục có lỗi", count(total as u64)),
        lines,
        buttons: vec![Choice::safe(CLOSE)],
        can_repeat: false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_in_a_movie() {
        let clock = |seconds| clock(Duration::from_secs(seconds));
        assert_eq!(clock(0), "0:00");
        assert_eq!(clock(75), "1:15");
        assert_eq!(clock(3600 + 62), "1:01:02");
    }

    #[test]
    fn sizes() {
        for (bytes, expected) in [
            (0, "0 B"),
            (1023, "1.023 B"),
            (1024, "1 KB"),
            (1536, "1,5 KB"),
            (10 * 1024 + 512, "10,5 KB"),
            (250 * 1024 + 700, "251 KB"),
            (1024 * 1024 - 1, "1 MB"),
            (5_000_000_000, "4,7 GB"),
            (u64::MAX, "16.777.216 TB"),
        ] {
            assert_eq!(size(bytes), expected, "{bytes}");
        }
    }

    #[test]
    fn counts_group_their_digits() {
        assert_eq!(count(0), "0");
        assert_eq!(count(999), "999");
        assert_eq!(count(100_000), "100.000");
        assert_eq!(count(1_234_567), "1.234.567");
    }

    #[test]
    fn kinds() {
        let table = fm_testkit::table(&["a.docx", "README", "sub\\"]);
        let kinds: Vec<_> = table.iter().map(|entry| kind(&entry)).collect();
        assert_eq!(kinds, ["DOCX", "Tệp", "Thư mục"]);
    }

    #[test]
    fn the_status_line_counts_what_is_shown() {
        let ready = Counts {
            shown: 1234,
            total: 1240,
            hidden: 6,
            is_filtered: false,
            chosen: (0, Some(0)),
        };
        assert_eq!(status(Status::Ready, ready), "1.234 mục, 6 mục đang ẩn");
        let filtered = Counts {
            shown: 3,
            is_filtered: true,
            ..ready
        };
        assert_eq!(
            status(Status::Ready, filtered),
            "3 trong 1.234 mục, 6 mục đang ẩn"
        );
        let whole = Counts {
            shown: 5,
            total: 5,
            hidden: 0,
            is_filtered: false,
            chosen: (0, Some(0)),
        };
        assert_eq!(status(Status::Ready, whole), "5 mục");
        for (chosen, expected) in [
            ((2, Some(2048)), "5 mục, đã chọn 2, 2 KB"),
            ((3, None), "5 mục, đã chọn 3"),
        ] {
            let counts = Counts { chosen, ..whole };
            assert_eq!(status(Status::Ready, counts), expected);
        }
        assert_eq!(status(Status::Loading, whole), "Đang đọc, 5 mục");
        assert_eq!(
            status(Status::Outdated(ListError::Unreachable), whole),
            "Mất kết nối, danh sách cũ, 5 mục"
        );
    }

    #[test]
    fn progress_says_what_is_known() {
        let copy = Progress {
            files_done: 3,
            files: 10,
            bytes_done: 1536,
            bytes: 4096,
            ..Progress::default()
        };
        let delete = Progress {
            bytes_done: 0,
            bytes: 0,
            ..copy
        };
        // A file that grew while it was copied.
        let grown = Progress {
            bytes_done: 5000,
            ..copy
        };
        let counting = Progress {
            is_counting: true,
            ..copy
        };
        let waiting = Progress {
            is_waiting: true,
            ..Progress::default()
        };
        for (now, is_paused, is_stopping, percent, line) in [
            (copy, false, false, Some(37), "37%, 1,5 KB / 4 KB"),
            (copy, true, false, Some(37), "Đang nghỉ, 37%, 1,5 KB / 4 KB"),
            (copy, true, true, Some(37), "Đang dừng"),
            (delete, false, false, Some(30), "30%, 3 / 10 mục"),
            (grown, false, false, Some(100), "100%, 4 KB / 4 KB"),
            (counting, false, false, None, "Đang đếm, 10 file"),
            (waiting, false, false, None, "Chờ tác vụ trước"),
            (Progress::default(), false, false, None, "Đang bắt đầu"),
        ] {
            assert_eq!(
                progress(&now, is_paused, is_stopping),
                (percent, line.to_owned())
            );
        }
    }

    #[test]
    fn the_end_of_a_job_hides_nothing() {
        let copy = Request::Copy {
            items: vec![r"C:\a".into(), r"C:\b".into()],
            to: r"D:\Ảnh".into(),
        };
        let recycle = Request::Recycle {
            items: vec![r"C:\a.txt".into()],
        };
        let failure = Failure {
            item: r"C:\a".into(),
            to: None,
            error: OpError::InUse,
        };
        let summary = Summary::default;
        for (request, summary, expected) in [
            (
                &copy,
                Summary {
                    done: 1204,
                    ..summary()
                },
                r"Đã chép 1.204 mục sang D:\Ảnh",
            ),
            (
                &copy,
                Summary {
                    done: 98,
                    skipped: 1,
                    lost_streams: 3,
                    failed: vec![failure.clone(), failure.clone()],
                    left_behind: vec![r"D:\x.tmp".into()],
                    is_cancelled: true,
                    ..summary()
                },
                "Đã chép 98 mục sang D:\\Ảnh rồi dừng, 2 mục lỗi, 1 mục bỏ qua, \
                 3 bản chép thiếu dữ liệu đi kèm, 1 file tạm còn sót",
            ),
            // Two empty folders, for which there is nothing to count.
            (&copy, summary(), r"Đã xong: Chép 2 mục sang D:\Ảnh"),
            (
                &recycle,
                Summary {
                    erased: 1,
                    ..summary()
                },
                "Đã xong: Bỏ a.txt vào Thùng rác, 1 mục đã bị Windows xóa hẳn",
            ),
            (
                &recycle,
                Summary {
                    failed: vec![failure],
                    ..summary()
                },
                "Không làm được: Bỏ a.txt vào Thùng rác, 1 mục lỗi",
            ),
        ] {
            assert_eq!(ended(request, &summary), expected);
        }
    }

    #[test]
    fn questions_say_what_is_at_stake() {
        let file = |size| Facts {
            id: None,
            kind: Kind::File,
            size,
            modified: 7,
            attributes: 0,
        };
        let same_name = Question::SameName {
            from: r"C:\a.txt".into(),
            ours: file(2048),
            to: r"D:\Ảnh\a.txt".into(),
            theirs: file(1024),
        };
        let prompt = question(&same_name, |date| format!("ngày {date}"));
        assert_eq!(prompt.title, r"a.txt đã có trong D:\Ảnh");
        assert_eq!(
            prompt.lines,
            [
                "Đang có ở đó: 1 KB, sửa ngày 7",
                r"Đưa đến từ C:\a.txt: 2 KB, sửa ngày 7"
            ]
        );
        let erase = Question::Erase {
            items: (0..7).map(|ix| format!(r"C:\{ix}").into()).collect(),
            instead_of_recycling: true,
        };
        let prompt = question(&erase, |_| String::new());
        assert_eq!(prompt.title, "Xóa hẳn 7 mục?");
        assert_eq!(prompt.lines.len(), 8);
        assert_eq!(prompt.lines[7], "và 2 mục khác");
        // The first button is what Enter means, so it must be harmless whatever is asked.
        for asked in [
            same_name,
            erase,
            Question::LosesStreams { item: "a".into() },
            Question::NoSpace { needed: 2, free: 1 },
            Question::Stuck {
                at: "a".into(),
                error: OpError::DiskFull,
            },
        ] {
            let prompt = question(&asked, |_| String::new());
            assert!(!prompt.buttons[0].is_dangerous, "{prompt:?}");
            assert_eq!(prompt.buttons.len(), asked.replies().len());
        }
    }

    #[test]
    fn many_errors_do_not_fill_the_screen() {
        let failure = |ix| Failure {
            item: format!(r"C:\{ix}").into(),
            to: None,
            error: OpError::AccessDenied,
        };
        let summary = Summary {
            failed: (0..1000).map(failure).collect(),
            ..Summary::default()
        };
        let prompt = errors(&summary);
        assert_eq!(prompt.title, "1.000 mục có lỗi");
        assert_eq!(prompt.lines.len(), 201);
        assert_eq!(prompt.lines[200], "và 800 mục khác");
    }
}

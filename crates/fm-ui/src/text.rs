//! Every word a person reads in the window.

use fm_core::{DriveKind, Entry, SortBy};
use fm_engine::{ListError, OpenError};

use crate::browser::{Notice, Status};

pub const DRIVES: &str = "Các ổ đĩa";
pub const ADDRESS: &str = "Địa chỉ";
pub const FILTER: &str = "Lọc theo tên";
pub const FILES: &str = "Danh sách file";
pub const BACK: &str = "Lùi";
pub const FORWARD: &str = "Tới";
pub const UP: &str = "Lên thư mục cha";
pub const EMPTY: &str = "Thư mục trống";
pub const TABS: &str = "Các tab";
pub const NEW_TAB: &str = "Mở tab mới";
pub const DIVIDER: &str = "Vạch chia hai khung";
pub const NO_MATCH: &str = "Không có tên nào khớp";

pub fn close_tab(name: &str) -> String {
    format!("Đóng tab {name}")
}

pub fn column(by: SortBy) -> &'static str {
    match by {
        SortBy::Name => "Tên",
        SortBy::Modified => "Ngày sửa",
        SortBy::Kind => "Loại",
        SortBy::Size => "Kích thước",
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
    match counts.chosen {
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
                OpenError::NoApplication => "chưa có ứng dụng nào cho loại file này".to_owned(),
                OpenError::PathTooLong => {
                    "đường dẫn quá dài, ứng dụng khác không đọc được".to_owned()
                }
                OpenError::Other { code } => format!("Windows báo lỗi {code}"),
            };
            format!("Không mở được {name}: {reason}")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
}

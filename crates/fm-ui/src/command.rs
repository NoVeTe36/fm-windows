//! What the buttons and menus can do. Each does the same as its key.

use fm_core::SortBy;
use gpui::Action;

use crate::browser_view::{
    ChooseAll, CopyAcross, FindBelow, MoveAcross, NewFolder, Open, OpenInTab, OpenPlace, Refresh,
    Rename, ShowPreview, ToggleHidden,
};
use crate::text;
use crate::workspace_view::{
    CopyFiles, CopyPath, CutFiles, Erase, MoreOptions, OpenTerminal, OpenWith, PackRar, PackZip,
    PasteFiles, Recycle, ShowProperties, TogglePreviewPane, ToggleSecondPane, ToggleSidebar,
    UnpackHere, UnpackToFolder,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Command {
    NewFolder,
    Cut,
    Copy,
    Paste,
    Rename,
    Recycle,
    Erase,
    Open,
    OpenInTab,
    OpenPlace,
    Preview,
    CopyAcross,
    MoveAcross,
    ChooseAll,
    Refresh,
    FindBelow,
    ToggleHidden,
    ToggleSecondPane,
    ToggleSidebar,
    TogglePreviewPane,
    OpenWith,
    CopyPath,
    UnpackHere,
    UnpackToFolder,
    PackRar,
    PackZip,
    Terminal,
    Properties,
    MoreOptions,
    Sort(SortBy),
    Descending(bool),
}

impl Command {
    /// The action that the key sends. The column names have no keys, and so no actions.
    pub fn action(self) -> Option<Box<dyn Action>> {
        Some(match self {
            Self::NewFolder => Box::new(NewFolder),
            Self::Cut => Box::new(CutFiles),
            Self::Copy => Box::new(CopyFiles),
            Self::Paste => Box::new(PasteFiles),
            Self::Rename => Box::new(Rename),
            Self::Recycle => Box::new(Recycle),
            Self::Erase => Box::new(Erase),
            Self::Open => Box::new(Open),
            Self::OpenInTab => Box::new(OpenInTab),
            Self::OpenPlace => Box::new(OpenPlace),
            Self::Preview => Box::new(ShowPreview),
            Self::CopyAcross => Box::new(CopyAcross),
            Self::MoveAcross => Box::new(MoveAcross),
            Self::ChooseAll => Box::new(ChooseAll),
            Self::Refresh => Box::new(Refresh),
            Self::FindBelow => Box::new(FindBelow),
            Self::ToggleHidden => Box::new(ToggleHidden),
            Self::ToggleSecondPane => Box::new(ToggleSecondPane),
            Self::ToggleSidebar => Box::new(ToggleSidebar),
            Self::TogglePreviewPane => Box::new(TogglePreviewPane),
            Self::OpenWith => Box::new(OpenWith),
            Self::CopyPath => Box::new(CopyPath),
            Self::UnpackHere => Box::new(UnpackHere),
            Self::UnpackToFolder => Box::new(UnpackToFolder),
            Self::PackRar => Box::new(PackRar),
            Self::PackZip => Box::new(PackZip),
            Self::Terminal => Box::new(OpenTerminal),
            Self::Properties => Box::new(ShowProperties),
            Self::MoreOptions => Box::new(MoreOptions),
            Self::Sort(_) | Self::Descending(_) => return None,
        })
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::NewFolder => text::NEW_FOLDER_NAME,
            Self::Cut => "Cắt",
            Self::Copy => "Chép",
            Self::Paste => "Dán",
            Self::Rename => "Đổi tên",
            Self::Recycle => "Xóa vào Thùng rác",
            Self::Erase => "Xóa hẳn…",
            Self::Open => "Mở",
            Self::OpenInTab => "Mở trong tab mới",
            Self::OpenPlace => "Mở thư mục chứa nó",
            Self::Preview => "Xem trước",
            Self::CopyAcross => text::COPY_ACROSS,
            Self::MoveAcross => text::MOVE_ACROSS,
            Self::ChooseAll => "Chọn tất cả",
            Self::Refresh => "Làm mới",
            Self::FindBelow => text::SEARCH,
            Self::ToggleHidden => "Mục ẩn",
            Self::ToggleSecondPane => "Hai khung cạnh nhau",
            Self::ToggleSidebar => "Cột bên trái",
            Self::TogglePreviewPane => text::PREVIEW_PANE,
            Self::OpenWith => "Mở bằng…",
            Self::CopyPath => "Chép đường dẫn",
            Self::UnpackHere => "Giải nén tại đây",
            Self::UnpackToFolder => "Giải nén vào thư mục riêng",
            Self::PackRar => "Nén thành file RAR",
            Self::PackZip => "Nén thành file ZIP",
            Self::Terminal => "Mở trong Terminal",
            Self::Properties => "Thuộc tính",
            Self::MoreOptions => "Thêm lựa chọn…",
            Self::Sort(by) => text::column(by),
            Self::Descending(false) => "Tăng dần",
            Self::Descending(true) => "Giảm dần",
        }
    }

    /// The keys that do the same, as they are written on the keyboard.
    pub fn keys(self) -> &'static str {
        match self {
            Self::NewFolder => "Ctrl+Shift+N",
            Self::Cut => "Ctrl+X",
            Self::Copy => "Ctrl+C",
            Self::Paste => "Ctrl+V",
            Self::Rename => "F2",
            Self::Recycle => "Delete",
            Self::Erase => "Shift+Delete",
            Self::Open => "Enter",
            Self::OpenInTab => "Ctrl+Enter",
            Self::OpenPlace => "Ctrl+Shift+Enter",
            Self::Preview => "Space",
            Self::CopyAcross => "Ctrl+Shift+C",
            Self::MoveAcross => "Ctrl+Shift+X",
            Self::ChooseAll => "Ctrl+A",
            Self::Refresh => "F5",
            Self::FindBelow => "Ctrl+Shift+F",
            Self::ToggleHidden => "Ctrl+H",
            Self::ToggleSecondPane => "Ctrl+\\",
            Self::TogglePreviewPane => "Alt+P",
            Self::Properties => "Alt+Enter",
            Self::ToggleSidebar
            | Self::OpenWith
            | Self::CopyPath
            | Self::UnpackHere
            | Self::UnpackToFolder
            | Self::PackRar
            | Self::PackZip
            | Self::Terminal
            | Self::MoreOptions
            | Self::Sort(_)
            | Self::Descending(_) => "",
        }
    }

    /// From the icons that are part of Windows 11.
    pub fn icon(self) -> &'static str {
        match self {
            Self::NewFolder => "\u{E8F4}",
            Self::Cut => "\u{E8C6}",
            Self::Copy => "\u{E8C8}",
            Self::Paste => "\u{E77F}",
            Self::Rename => "\u{E8AC}",
            Self::Recycle => "\u{E74D}",
            Self::Open => "\u{E8E5}",
            Self::OpenInTab => "\u{E8A7}",
            Self::OpenPlace => "\u{E838}",
            Self::Preview => "\u{E7B3}",
            Self::CopyAcross => "\u{E8AB}",
            Self::MoveAcross => "\u{E8DE}",
            Self::ChooseAll => "\u{E8B3}",
            Self::Refresh => "\u{E72C}",
            Self::FindBelow => "\u{E721}",
            Self::TogglePreviewPane => "\u{E90D}",
            Self::OpenWith => "\u{E7AC}",
            Self::CopyPath => "\u{E71B}",
            Self::UnpackHere | Self::UnpackToFolder => "\u{E896}",
            Self::PackRar | Self::PackZip => "\u{E7B8}",
            Self::Terminal => "\u{E756}",
            Self::Properties => "\u{E946}",
            Self::MoreOptions => "\u{E712}",
            Self::Erase
            | Self::ToggleHidden
            | Self::ToggleSecondPane
            | Self::ToggleSidebar
            | Self::Sort(_)
            | Self::Descending(_) => "",
        }
    }
}

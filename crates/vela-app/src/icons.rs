//! Vela's Lucide icons (ISC), embedded from `crates/vela-app/assets/icons` and
//! drawn at 16 px by default, one colour through `currentColor`.

use rune::{El, Icon, icon as rune_icon};

macro_rules! lucide {
    ($($id:ident => $file:literal),+ $(,)?) => {
        $(pub static $id: Icon = Icon::svg(concat!("vela/", $file), include_str!(concat!("../assets/icons/", $file, ".svg")));)+
        /// Every embedded icon file, for tests.
        #[cfg(test)]
        pub static FILES: &[(&str, &Icon)] = &[$(($file, &$id)),+];
    };
}

pub(crate) mod svg {
    use super::Icon;
    lucide! {
        ACTIVITY => "activity",
        ARROW_LEFT => "arrow-left",
        ARROW_RIGHT => "arrow-right",
        ARROW_UP => "arrow-up",
        CHECK => "check",
        CHEVRON_DOWN => "chevron-down",
        CHEVRON_LEFT => "chevron-left",
        CHEVRON_RIGHT => "chevron-right",
        CHEVRONS_UP_DOWN => "chevrons-up-down",
        CIRCLE_ALERT => "circle-alert",
        CIRCLE_ARROW_DOWN => "circle-arrow-down",
        CLOCK => "clock",
        COPY => "copy",
        DOWNLOAD => "download",
        ELLIPSIS => "ellipsis",
        EXTERNAL_LINK => "external-link",
        EYE => "eye",
        EYE_OFF => "eye-off",
        FILE => "file",
        FILE_PEN => "file-pen",
        FILE_PLUS => "file-plus",
        FILE_SYMLINK => "file-symlink",
        FILE_TEXT => "file-text",
        FOLDER => "folder",
        FOLDER_OPEN => "folder-open",
        FOLDER_PLUS => "folder-plus",
        KEY_ROUND => "key-round",
        LOADER_CIRCLE => "loader-circle",
        LOCK => "lock",
        MINUS => "minus",
        MONITOR => "monitor",
        MOON => "moon",
        PALETTE => "palette",
        PANEL_BOTTOM => "panel-bottom",
        PANEL_LEFT => "panel-left",
        PENCIL => "pencil",
        PIN => "pin",
        PIN_OFF => "pin-off",
        PLAY => "play",
        PLUG => "plug",
        PLUS => "plus",
        REFRESH_CW => "refresh-cw",
        ROTATE_CCW => "rotate-ccw",
        ROTATE_CW => "rotate-cw",
        SEARCH => "search",
        SETTINGS => "settings",
        SHARE => "share",
        SHIELD => "shield",
        SHIELD_OFF => "shield-off",
        SQUARE_TERMINAL => "square-terminal",
        SUN => "sun",
        TRASH_2 => "trash-2",
        TRIANGLE_ALERT => "triangle-alert",
        UNDO_2 => "undo-2",
        UNPLUG => "unplug",
        UPLOAD => "upload",
        X => "x",
        CLOUD => "cloud",
        CONTAINER => "container",
        CPU => "cpu",
        DATABASE => "database",
        GLOBE => "globe",
        HARD_DRIVE => "hard-drive",
        HOUSE => "house",
        LAPTOP => "laptop",
        ROUTER => "router",
        SERVER => "server",
        TERMINAL => "terminal",
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum IconName {
    Back,
    Forward,
    Up,
    Refresh,
    Eye,
    EyeOff,
    Sidebar,
    ChevronRight,
    ChevronDown,
    Folder,
    PanelBottom,
    SquareTerminal,
    FolderOpen,
    File,
    FilePlus,
    FileText,
    Symlink,
    ArrowRight,
    ArrowLeft,
    Upload,
    Download,
    Pin,
    PinOff,
    Check,
    Plus,
    Settings,
    Close,
    Trash,
    Pencil,
    Copy,
    FolderPlus,
    Play,
    ExternalLink,
    Share,
    Undo,
    Warning,
    Clock,
    Error,
    Key,
    Lock,
    Shield,
    ShieldOff,
    Activity,
    Plug,
    Unplug,
    Spinner,
    Edits,
    Search,
    Palette,
    Monitor,
    Moon,
    Sun,
    ChevronsUpDown,
    RotateCcw,
    RefreshCw,
    CircleArrowDown,
    Minus,
    Ellipsis,
}

impl IconName {
    pub fn icon(self) -> &'static Icon {
        match self {
            Self::Back => &svg::CHEVRON_LEFT,
            Self::Forward => &svg::CHEVRON_RIGHT,
            Self::Up => &svg::ARROW_UP,
            Self::Refresh => &svg::ROTATE_CW,
            Self::Eye => &svg::EYE,
            Self::EyeOff => &svg::EYE_OFF,
            Self::Sidebar => &svg::PANEL_LEFT,
            Self::ChevronRight => &svg::CHEVRON_RIGHT,
            Self::ChevronDown => &svg::CHEVRON_DOWN,
            Self::Folder => &svg::FOLDER,
            Self::PanelBottom => &svg::PANEL_BOTTOM,
            Self::SquareTerminal => &svg::SQUARE_TERMINAL,
            Self::FolderOpen => &svg::FOLDER_OPEN,
            Self::File => &svg::FILE,
            Self::FilePlus => &svg::FILE_PLUS,
            Self::FileText => &svg::FILE_TEXT,
            Self::Symlink => &svg::FILE_SYMLINK,
            Self::ArrowRight => &svg::ARROW_RIGHT,
            Self::ArrowLeft => &svg::ARROW_LEFT,
            Self::Upload => &svg::UPLOAD,
            Self::Download => &svg::DOWNLOAD,
            Self::Pin => &svg::PIN,
            Self::PinOff => &svg::PIN_OFF,
            Self::Check => &svg::CHECK,
            Self::Plus => &svg::PLUS,
            Self::Settings => &svg::SETTINGS,
            Self::Close => &svg::X,
            Self::Trash => &svg::TRASH_2,
            Self::Pencil => &svg::PENCIL,
            Self::Copy => &svg::COPY,
            Self::FolderPlus => &svg::FOLDER_PLUS,
            Self::Play => &svg::PLAY,
            Self::ExternalLink => &svg::EXTERNAL_LINK,
            Self::Share => &svg::SHARE,
            Self::Undo => &svg::UNDO_2,
            Self::Warning => &svg::TRIANGLE_ALERT,
            Self::Clock => &svg::CLOCK,
            Self::Error => &svg::CIRCLE_ALERT,
            Self::Key => &svg::KEY_ROUND,
            Self::Lock => &svg::LOCK,
            Self::Shield => &svg::SHIELD,
            Self::ShieldOff => &svg::SHIELD_OFF,
            Self::Activity => &svg::ACTIVITY,
            Self::Plug => &svg::PLUG,
            Self::Unplug => &svg::UNPLUG,
            Self::Spinner => &svg::LOADER_CIRCLE,
            Self::Edits => &svg::FILE_PEN,
            Self::Search => &svg::SEARCH,
            Self::Palette => &svg::PALETTE,
            Self::Monitor => &svg::MONITOR,
            Self::Moon => &svg::MOON,
            Self::Sun => &svg::SUN,
            Self::ChevronsUpDown => &svg::CHEVRONS_UP_DOWN,
            Self::RotateCcw => &svg::ROTATE_CCW,
            Self::RefreshCw => &svg::REFRESH_CW,
            Self::CircleArrowDown => &svg::CIRCLE_ARROW_DOWN,
            Self::Minus => &svg::MINUS,
            Self::Ellipsis => &svg::ELLIPSIS,
        }
    }
}

/// A 16 px icon in `currentColor`; set the colour with `.color(..)`.
pub fn icon(name: IconName) -> El {
    sized(name, 16.)
}

pub fn sized(name: IconName, size: f32) -> El {
    rune_icon(name.icon(), size)
}

#[cfg(test)]
mod tests {
    #[test]
    fn every_icon_is_a_thin_lucide_svg() {
        for (file, icon) in super::svg::FILES {
            let body = icon.body;
            let rest = body.strip_prefix("<!--").expect(file);
            assert!(
                rest.split_once("-->")
                    .unwrap()
                    .1
                    .trim_start()
                    .starts_with("<svg"),
                "{file}"
            );
            assert!(body.contains("stroke=\"currentColor\""), "{file}");
            assert!(body.contains("stroke-width=\"1.75\""), "{file}");
        }
    }
}

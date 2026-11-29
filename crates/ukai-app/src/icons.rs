//! Stroke icons drawn inline, so they follow `currentColor` and need no font.

use dioxus::prelude::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Icon {
    Plus,
    Close,
    SplitRight,
    SplitDown,
    Reload,
    Folder,
    Send,
    Stop,
    Chevron,
    Document,
    External,
    Paperclip,
    Search,
    Copy,
    Check,
    History,
    Mic,
    Back,
    Globe,
    Terminal,
    Book,
    Cloud,
    Monitor,
    Diff,
    Download,
    Trash,
    Sidebar,
    SidebarDetail,
    Secretary,
    Chart,
    Flow,
    Power,
}

impl Icon {
    /// Path data on a 16×16 grid.
    fn paths(self) -> &'static [&'static str] {
        match self {
            Self::Plus => &["M8 3.5v9", "M3.5 8h9"],
            Self::Power => &["M8 2.5v5", "M4.8 4.8a4.5 4.5 0 1 0 6.4 0"],
            Self::Flow => &[
                "M2.5 2.5h5v3h-5z",
                "M8.5 10.5h5v3h-5z",
                "M5 5.5v4.5c0 1.3.7 2 2 2h1.5",
            ],
            Self::Chart => &["M2.5 13.5h11", "M4.5 11V8", "M8 11V4.5", "M11.5 11V6.5"],
            Self::Close => &["M4.5 4.5l7 7", "M11.5 4.5l-7 7"],
            Self::SplitRight => &["M2.5 3.5h11v9h-11z", "M8 3.5v9"],
            Self::SplitDown => &["M2.5 3.5h11v9h-11z", "M2.5 8h11"],
            Self::Reload => &["M12.5 8a4.5 4.5 0 1 1-1.3-3.2", "M12.5 2.5v2.8h-2.8"],
            Self::Folder => &[
                "M2 4.5c0-.6.4-1 1-1h3l1.5 1.5H13c.6 0 1 .4 1 1v6c0 .6-.4 1-1 1H3c-.6 0-1-.4-1-1z",
            ],
            Self::Send => &["M8 12.5v-9", "M4 7.5l4-4 4 4"],
            Self::Stop => &["M5.5 5.5h5v5h-5z"],
            Self::Chevron => &["M6 4l4 4-4 4"],
            Self::Document => &["M4 2.5h5l3 3v8H4z", "M9 2.5v3h3", "M6 9h4", "M6 11h4"],
            Self::External => &["M9 3h4v4", "M13 3l-6 6", "M11 9.5v3H3.5V5h3"],
            Self::Paperclip => &[
                "M12.5 7.5l-4.8 4.8a2.8 2.8 0 0 1-4-4l5-5a1.9 1.9 0 0 1 2.7 2.7l-5 5a.9.9 0 0 1-1.3-1.3l4.6-4.6",
            ],
            Self::Search => &[
                "M7 2.5a4.5 4.5 0 1 0 0 9 4.5 4.5 0 1 0 0-9z",
                "M10.3 10.3l3.2 3.2",
            ],
            Self::Copy => &["M5.5 5.5h8v8h-8z", "M10.5 5.5v-3h-8v8h3"],
            Self::Check => &["M3.5 8.5l3 3 6-7"],
            Self::History => &[
                "M8 2.5a5.5 5.5 0 1 0 0 11 5.5 5.5 0 1 0 0-11z",
                "M8 5v3l2 1.5",
            ],
            Self::Mic => &[
                "M6 4.5a2 2 0 0 1 4 0v3a2 2 0 0 1-4 0z",
                "M3.5 7.5a4.5 4.5 0 0 0 9 0",
                "M8 12v2",
            ],
            Self::Back => &["M10 4l-4 4 4 4"],
            Self::Terminal => &["M3.5 4.5l3.5 3.5-3.5 3.5", "M8.5 11.5h4"],
            Self::Book => &[
                "M8 4.5c-1.3-1-3-1.5-5.5-1.5v9c2.5 0 4.2.5 5.5 1.5 1.3-1 3-1.5 5.5-1.5V3c-2.5 0-4.2.5-5.5 1.5z",
                "M8 4.5v9",
            ],
            Self::Cloud => &["M4.5 12.5a3 3 0 0 1-.4-6 4 4 0 0 1 7.7-.9 3.2 3.2 0 0 1-.3 6.9z"],
            Self::Monitor => &["M2.5 3.5h11v7.5h-11z", "M6 13.5h4", "M8 11v2.5"],
            Self::Download => &["M8 2.5v7.5", "M4.5 6.5L8 10l3.5-3.5", "M3 13h10"],
            Self::Trash => &[
                "M3 4.5h10",
                "M6.5 4.5V3h3v1.5",
                "M4.5 4.5l.5 8.5h6l.5-8.5",
                "M6.75 7v3.5",
                "M9.25 7v3.5",
            ],
            Self::Sidebar => &["M2.5 3.5h11v9h-11z", "M6 3.5v9"],
            Self::SidebarDetail => &["M2.5 3.5h11v9h-11z", "M6 3.5v9", "M9.5 3.5v9"],
            Self::Secretary => &[
                "M2.5 4.5h11",
                "M2.5 8h6",
                "M2.5 11.5h4",
                "M11.5 9a2 2 0 1 0 0 4 2 2 0 1 0 0-4z",
            ],
            Self::Diff => &["M5 2.5v5", "M2.5 5h5", "M8.5 11h5", "M3.5 13.5l9-9"],
            Self::Globe => &[
                "M8 2.5a5.5 5.5 0 1 0 0 11 5.5 5.5 0 1 0 0-11z",
                "M2.5 8h11",
                "M8 2.5c-1.6 1.5-2.4 3.4-2.4 5.5s.8 4 2.4 5.5",
                "M8 2.5c1.6 1.5 2.4 3.4 2.4 5.5s-.8 4-2.4 5.5",
            ],
        }
    }
}

#[component]
pub fn Svg(icon: Icon, #[props(default = 14)] size: u32) -> Element {
    rsx! {
        svg {
            class: "glyph",
            width: "{size}",
            height: "{size}",
            view_box: "0 0 16 16",
            fill: "none",
            stroke: "currentColor",
            stroke_width: "1.4",
            stroke_linecap: "round",
            stroke_linejoin: "round",
            "aria-hidden": "true",
            for d in icon.paths() {
                path { d: *d }
            }
        }
    }
}

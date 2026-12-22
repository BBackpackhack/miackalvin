//! Inline SVG icon set (24×24, 2px strokes, `currentColor`).
//!
//! Drawn for Miackalvin; add icons by extending [`IconName`] and [`paths`].

use leptos::prelude::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum IconName {
    Hash,
    Mail,
    Volume,
    Megaphone,
    Forum,
    Stage,
    Thread,
    Lock,
    ChevronDown,
    ChevronRight,
    ChevronLeft,
    Plus,
    Compass,
    Settings,
    Mic,
    MicOff,
    Headphones,
    HeadphonesOff,
    PhoneOff,
    Users,
    UserPlus,
    User,
    Pin,
    Search,
    At,
    Bell,
    X,
    Check,
    Smile,
    Reply,
    Pencil,
    Trash,
    More,
    Paperclip,
    Upload,
    File,
    Image,
    Download,
    External,
    Copy,
    Link,
    Shield,
    Palette,
    Eye,
    Keyboard,
    Globe,
    LogOut,
    Monitor,
    Phone,
    Crown,
    ArrowDown,
    Alert,
    Info,
    CheckCircle,
    Sparkles,
    Moon,
    Sun,
    Inbox,
    Message,
    Menu,
    Sliders,
    Refresh,
    Folder,
    WifiOff,
    Key,
    Server,
    Heart,
    Gamepad,
    Book,
    Accessibility,
    Video,
    Poll,
    Wave,
}

fn paths(name: IconName) -> &'static [&'static str] {
    use IconName::*;
    match name {
        Hash => &["M5 9h15", "M4 15h15", "M10 3 8 21", "M16 3l-2 18"],
        Volume => &[
            "M11 5 6 9H3v6h3l5 4z",
            "M15.5 8.5a5 5 0 0 1 0 7",
            "M18.4 5.6a9 9 0 0 1 0 12.8",
        ],
        Megaphone => &[
            "M3 11v2a1 1 0 0 0 1 1h2l5 4V6L6 10H4a1 1 0 0 0-1 1z",
            "M11 6c4 0 7-2 9-3v18c-2-1-5-3-9-3",
            "M7 14l1 5h2.5",
        ],
        Forum => &[
            "M4 5h12a2 2 0 0 1 2 2v6a2 2 0 0 1-2 2H9l-4 3v-3H4a2 2 0 0 1-2-2V7a2 2 0 0 1 2-2z",
            "M21 9v8a2 2 0 0 1-2 2h-1v2l-3-2",
        ],
        Stage => &[
            "M12 12m-2 0a2 2 0 1 0 4 0a2 2 0 1 0-4 0",
            "M7.8 7.8a6 6 0 0 0 0 8.4",
            "M16.2 16.2a6 6 0 0 0 0-8.4",
            "M4.9 4.9a10 10 0 0 0 0 14.2",
            "M19.1 19.1a10 10 0 0 0 0-14.2",
        ],
        Thread => &[
            "M5 4v10a4 4 0 0 0 4 4h10",
            "M15 14l4 4-4 4",
            "M9 8h8",
            "M9 12h5",
        ],
        Lock => &[
            "M5 11h14a1 1 0 0 1 1 1v8a1 1 0 0 1-1 1H5a1 1 0 0 1-1-1v-8a1 1 0 0 1 1-1z",
            "M8 11V7a4 4 0 0 1 8 0v4",
        ],
        ChevronDown => &["M6 9l6 6 6-6"],
        ChevronRight => &["M9 6l6 6-6 6"],
        ChevronLeft => &["M15 6l-6 6 6 6"],
        Plus => &["M12 5v14", "M5 12h14"],
        Compass => &[
            "M12 12m-9 0a9 9 0 1 0 18 0a9 9 0 1 0-18 0",
            "M15.5 8.5l-2 5-5 2 2-5z",
        ],
        Settings => &[
            "M12 12m-3 0a3 3 0 1 0 6 0a3 3 0 1 0-6 0",
            "M19.4 15a1.7 1.7 0 0 0 .3 1.8l.1.1a2 2 0 1 1-2.8 2.8l-.1-.1a1.7 1.7 0 0 0-1.8-.3 1.7 1.7 0 0 0-1 1.5V21a2 2 0 1 1-4 0v-.1a1.7 1.7 0 0 0-1.1-1.5 1.7 1.7 0 0 0-1.8.3l-.1.1a2 2 0 1 1-2.8-2.8l.1-.1a1.7 1.7 0 0 0 .3-1.8 1.7 1.7 0 0 0-1.5-1H3a2 2 0 1 1 0-4h.1a1.7 1.7 0 0 0 1.5-1.1 1.7 1.7 0 0 0-.3-1.8l-.1-.1a2 2 0 1 1 2.8-2.8l.1.1a1.7 1.7 0 0 0 1.8.3H9a1.7 1.7 0 0 0 1-1.5V3a2 2 0 1 1 4 0v.1a1.7 1.7 0 0 0 1 1.5 1.7 1.7 0 0 0 1.8-.3l.1-.1a2 2 0 1 1 2.8 2.8l-.1.1a1.7 1.7 0 0 0-.3 1.8V9a1.7 1.7 0 0 0 1.5 1H21a2 2 0 1 1 0 4h-.1a1.7 1.7 0 0 0-1.5 1z",
        ],
        Mic => &[
            "M12 3a3 3 0 0 1 3 3v6a3 3 0 0 1-6 0V6a3 3 0 0 1 3-3z",
            "M19 11a7 7 0 0 1-14 0",
            "M12 18v3",
        ],
        MicOff => &[
            "M3 3l18 18",
            "M9 9v3a3 3 0 0 0 5.1 2.1",
            "M15 9.3V6a3 3 0 0 0-5.9-.8",
            "M17 16.9A7 7 0 0 1 5 11",
            "M19 11a7 7 0 0 1-.4 2.3",
            "M12 18v3",
        ],
        Headphones => &[
            "M3 18v-6a9 9 0 0 1 18 0v6",
            "M21 19a2 2 0 0 1-2 2h-1a2 2 0 0 1-2-2v-3a2 2 0 0 1 2-2h3z",
            "M3 19a2 2 0 0 0 2 2h1a2 2 0 0 0 2-2v-3a2 2 0 0 0-2-2H3z",
        ],
        HeadphonesOff => &[
            "M3 3l18 18",
            "M3 18v-6a9 9 0 0 1 2.6-6.4",
            "M8.7 3.6A9 9 0 0 1 21 12v4",
            "M3 19a2 2 0 0 0 2 2h1a2 2 0 0 0 2-2v-3a2 2 0 0 0-2-2H3z",
        ],
        PhoneOff => &[
            "M10.7 13.3a16 16 0 0 0 3 2.3l1.3-1.3a2 2 0 0 1 2.1-.4c.8.3 1.7.5 2.6.6a2 2 0 0 1 1.7 2V19a2 2 0 0 1-2.2 2A19.8 19.8 0 0 1 3 4.2 2 2 0 0 1 5 2h2.5a2 2 0 0 1 2 1.7c.1.9.3 1.8.6 2.6a2 2 0 0 1-.4 2.1L8.4 9.7",
            "M22 2 2 22",
        ],
        Users => &[
            "M9 7m-4 0a4 4 0 1 0 8 0a4 4 0 1 0-8 0",
            "M2 21v-1a5 5 0 0 1 5-5h4a5 5 0 0 1 5 5v1",
            "M16 3.1a4 4 0 0 1 0 7.8",
            "M22 21v-1a5 5 0 0 0-3.5-4.8",
        ],
        UserPlus => &[
            "M9 7m-4 0a4 4 0 1 0 8 0a4 4 0 1 0-8 0",
            "M2 21v-1a5 5 0 0 1 5-5h4a5 5 0 0 1 5 5v1",
            "M19 8v6",
            "M16 11h6",
        ],
        User => &[
            "M12 8m-4 0a4 4 0 1 0 8 0a4 4 0 1 0-8 0",
            "M4 21v-1a6 6 0 0 1 6-6h4a6 6 0 0 1 6 6v1",
        ],
        Pin => &["M9 4h6l-1 5 4 4v2H6v-2l4-4z", "M12 15v6"],
        Search => &["M11 11m-7 0a7 7 0 1 0 14 0a7 7 0 1 0-14 0", "M20 20l-4-4"],
        At => &[
            "M12 12m-4 0a4 4 0 1 0 8 0a4 4 0 1 0-8 0",
            "M16 8v5a3 3 0 0 0 6 0v-1a10 10 0 1 0-4 8",
        ],
        Bell => &[
            "M6 8a6 6 0 0 1 12 0c0 7 3 9 3 9H3s3-2 3-9",
            "M10.3 21a2 2 0 0 0 3.4 0",
        ],
        X => &["M18 6 6 18", "M6 6l12 12"],
        Check => &["M20 6 9 17l-5-5"],
        Smile => &[
            "M12 12m-9 0a9 9 0 1 0 18 0a9 9 0 1 0-18 0",
            "M8 14s1.5 2 4 2 4-2 4-2",
            "M9 9h.01",
            "M15 9h.01",
        ],
        Reply => &["M9 14 4 9l5-5", "M4 9h10.5a5.5 5.5 0 0 1 0 11H11"],
        Pencil => &[
            "M17 3a2.8 2.8 0 1 1 4 4L7.5 20.5 2 22l1.5-5.5z",
            "M15 5l4 4",
        ],
        Trash => &[
            "M3 6h18",
            "M19 6v14a2 2 0 0 1-2 2H7a2 2 0 0 1-2-2V6",
            "M8 6V4a2 2 0 0 1 2-2h4a2 2 0 0 1 2 2v2",
            "M10 11v6",
            "M14 11v6",
        ],
        More => &["M5 12h.01", "M12 12h.01", "M19 12h.01"],
        Paperclip => &[
            "M21.4 11.1l-9.2 9.2a6 6 0 0 1-8.5-8.5l9.2-9.2a4 4 0 0 1 5.7 5.7l-9.2 9.2a2 2 0 0 1-2.8-2.8l8.5-8.5",
        ],
        Upload => &[
            "M21 15v4a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2v-4",
            "M17 8l-5-5-5 5",
            "M12 3v12",
        ],
        File => &[
            "M14 2H6a2 2 0 0 0-2 2v16a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V8z",
            "M14 2v6h6",
            "M8 13h8",
            "M8 17h5",
        ],
        Image => &[
            "M5 3h14a2 2 0 0 1 2 2v14a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2z",
            "M9 9m-2 0a2 2 0 1 0 4 0a2 2 0 1 0-4 0",
            "M21 15l-5-5L5 21",
        ],
        Download => &[
            "M21 15v4a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2v-4",
            "M7 10l5 5 5-5",
            "M12 15V3",
        ],
        External => &[
            "M18 13v6a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V8a2 2 0 0 1 2-2h6",
            "M15 3h6v6",
            "M10 14 21 3",
        ],
        Copy => &[
            "M10 9h9a2 2 0 0 1 2 2v9a2 2 0 0 1-2 2h-9a2 2 0 0 1-2-2v-9a2 2 0 0 1 2-2z",
            "M5 15H4a2 2 0 0 1-2-2V4a2 2 0 0 1 2-2h9a2 2 0 0 1 2 2v1",
        ],
        Link => &[
            "M10 13a5 5 0 0 0 7.5.5l3-3a5 5 0 0 0-7-7l-1.7 1.7",
            "M14 11a5 5 0 0 0-7.5-.5l-3 3a5 5 0 0 0 7 7l1.7-1.7",
        ],
        Shield => &[
            "M12 22s8-4 8-10V5l-8-3-8 3v7c0 6 8 10 8 10z",
            "M9 12l2 2 4-4",
        ],
        Palette => &[
            "M12 2a10 10 0 0 0 0 20c1.1 0 2-.9 2-2 0-.5-.2-1-.5-1.3-.3-.4-.5-.8-.5-1.3 0-1.1.9-2 2-2h2.4A5.6 5.6 0 0 0 22 9.8C22 5.5 17.5 2 12 2z",
            "M7.5 10.5h.01",
            "M11 7h.01",
            "M16 8.5h.01",
        ],
        Eye => &[
            "M2 12s3.5-7 10-7 10 7 10 7-3.5 7-10 7S2 12 2 12z",
            "M12 12m-3 0a3 3 0 1 0 6 0a3 3 0 1 0-6 0",
        ],
        Keyboard => &[
            "M4 5h16a2 2 0 0 1 2 2v10a2 2 0 0 1-2 2H4a2 2 0 0 1-2-2V7a2 2 0 0 1 2-2z",
            "M6 9h.01",
            "M10 9h.01",
            "M14 9h.01",
            "M18 9h.01",
            "M8 13h.01",
            "M16 13h.01",
            "M7 16h10",
        ],
        Globe => &[
            "M12 12m-9 0a9 9 0 1 0 18 0a9 9 0 1 0-18 0",
            "M3 12h18",
            "M12 3a14 14 0 0 1 0 18",
            "M12 3a14 14 0 0 0 0 18",
        ],
        LogOut => &[
            "M9 21H5a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2h4",
            "M16 17l5-5-5-5",
            "M21 12H9",
        ],
        Monitor => &[
            "M4 4h16a2 2 0 0 1 2 2v9a2 2 0 0 1-2 2H4a2 2 0 0 1-2-2V6a2 2 0 0 1 2-2z",
            "M8 21h8",
            "M12 17v4",
        ],
        Phone => &[
            "M8 2h8a2 2 0 0 1 2 2v16a2 2 0 0 1-2 2H8a2 2 0 0 1-2-2V4a2 2 0 0 1 2-2z",
            "M11 18h2",
        ],
        Crown => &["M3 8l4 4 5-7 5 7 4-4-2 11H5z", "M5 21h14"],
        ArrowDown => &["M12 5v14", "M19 12l-7 7-7-7"],
        Alert => &[
            "M12 12m-9 0a9 9 0 1 0 18 0a9 9 0 1 0-18 0",
            "M12 8v4",
            "M12 16h.01",
        ],
        Info => &[
            "M12 12m-9 0a9 9 0 1 0 18 0a9 9 0 1 0-18 0",
            "M12 16v-4",
            "M12 8h.01",
        ],
        CheckCircle => &[
            "M12 12m-9 0a9 9 0 1 0 18 0a9 9 0 1 0-18 0",
            "M8.5 12.5l2.5 2.5 4.5-5",
        ],
        Sparkles => &[
            "M12 3l1.8 4.7L18.5 9.5l-4.7 1.8L12 16l-1.8-4.7L5.5 9.5l4.7-1.8z",
            "M19 15l.8 2.2L22 18l-2.2.8L19 21l-.8-2.2L16 18l2.2-.8z",
            "M5 15l.6 1.4L7 17l-1.4.6L5 19l-.6-1.4L3 17l1.4-.6z",
        ],
        Moon => &["M21 12.8A9 9 0 1 1 11.2 3a7 7 0 0 0 9.8 9.8z"],
        Sun => &[
            "M12 12m-4 0a4 4 0 1 0 8 0a4 4 0 1 0-8 0",
            "M12 2v2",
            "M12 20v2",
            "M4.9 4.9l1.4 1.4",
            "M17.7 17.7l1.4 1.4",
            "M2 12h2",
            "M20 12h2",
            "M4.9 19.1l1.4-1.4",
            "M17.7 6.3l1.4-1.4",
        ],
        Mail => &[
            "M4 5h16a2 2 0 0 1 2 2v10a2 2 0 0 1-2 2H4a2 2 0 0 1-2-2V7a2 2 0 0 1 2-2z",
            "m22 7-10 6L2 7",
        ],
        Inbox => &[
            "M22 12h-6l-2 3h-4l-2-3H2",
            "M5.5 5.1 2 12v6a2 2 0 0 0 2 2h16a2 2 0 0 0 2-2v-6l-3.5-6.9A2 2 0 0 0 16.8 4H7.2a2 2 0 0 0-1.7 1.1z",
        ],
        Message => &[
            "M21 11.5a8.4 8.4 0 0 1-9 8.5 8.6 8.6 0 0 1-3.8-.9L3 21l1.9-5.2A8.4 8.4 0 0 1 12 3a8.4 8.4 0 0 1 9 8.5z",
        ],
        Menu => &["M4 6h16", "M4 12h16", "M4 18h16"],
        Sliders => &[
            "M4 21v-7",
            "M4 10V3",
            "M12 21v-9",
            "M12 8V3",
            "M20 21v-5",
            "M20 12V3",
            "M2 14h4",
            "M10 8h4",
            "M18 16h4",
        ],
        Refresh => &[
            "M21 12a9 9 0 0 1-15.5 6.2L3 16",
            "M3 12a9 9 0 0 1 15.5-6.2L21 8",
            "M21 3v5h-5",
            "M3 21v-5h5",
        ],
        Folder => &["M3 6a2 2 0 0 1 2-2h4l2 2h8a2 2 0 0 1 2 2v10a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2z"],
        WifiOff => &[
            "M2 2l20 20",
            "M8.5 16.5a5 5 0 0 1 7 0",
            "M2 8.8a15 15 0 0 1 4.2-2.6",
            "M10.7 5.1A15 15 0 0 1 22 8.8",
            "M16.9 11.3a10 10 0 0 1 2.1 1.4",
            "M5 12.7a10 10 0 0 1 5.2-2.4",
            "M12 20h.01",
        ],
        Key => &[
            "M7.5 15.5m-4.5 0a4.5 4.5 0 1 0 9 0a4.5 4.5 0 1 0-9 0",
            "M10.7 12.3 21 2",
            "M17 6l3 3",
            "M14 9l2 2",
        ],
        Server => &[
            "M4 3h16a1 1 0 0 1 1 1v6a1 1 0 0 1-1 1H4a1 1 0 0 1-1-1V4a1 1 0 0 1 1-1z",
            "M4 13h16a1 1 0 0 1 1 1v6a1 1 0 0 1-1 1H4a1 1 0 0 1-1-1v-6a1 1 0 0 1 1-1z",
            "M7 7h.01",
            "M7 17h.01",
        ],
        Heart => &[
            "M20.8 4.6a5.5 5.5 0 0 0-7.8 0L12 5.7l-1-1.1a5.5 5.5 0 0 0-7.8 7.8L12 21l8.8-8.6a5.5 5.5 0 0 0 0-7.8z",
        ],
        Gamepad => &[
            "M6 8h12a4 4 0 0 1 4 4v1a4 4 0 0 1-7 2.6l-.5-.6h-5l-.5.6A4 4 0 0 1 2 13v-1a4 4 0 0 1 4-4z",
            "M7 11v3",
            "M5.5 12.5h3",
            "M16 12h.01",
            "M18 13.5h.01",
        ],
        Book => &[
            "M4 19.5A2.5 2.5 0 0 1 6.5 17H20V3H6.5A2.5 2.5 0 0 0 4 5.5z",
            "M4 19.5A2.5 2.5 0 0 0 6.5 22H20v-5",
        ],
        Accessibility => &[
            "M12 4.5m-1.5 0a1.5 1.5 0 1 0 3 0a1.5 1.5 0 1 0-3 0",
            "M5 8l7 1.5L19 8",
            "M12 9.5V14l-3 7",
            "M12 14l3 7",
        ],
        Video => &[
            "M3 6h11a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2H3a1 1 0 0 1-1-1V7a1 1 0 0 1 1-1z",
            "M16 10l6-3v10l-6-3",
        ],
        Poll => &["M4 20V10", "M10 20V4", "M16 20v-7", "M22 20H2"],
        Wave => &[
            "M7 11.5V6a1.5 1.5 0 0 1 3 0v5",
            "M10 10.5V4.5a1.5 1.5 0 0 1 3 0V10",
            "M13 10V6a1.5 1.5 0 0 1 3 0v6",
            "M16 9.5a1.5 1.5 0 0 1 3 0V14a7 7 0 0 1-7 7h-1a7 7 0 0 1-5.4-2.6L3 15a1.5 1.5 0 0 1 2.3-2l1.7 1.8V11",
        ],
    }
}

/// An inline icon. Decorative by default (`aria-hidden`); pass `label` for
/// icons that carry meaning on their own.
#[component]
pub fn Icon(
    name: IconName,
    #[prop(optional)] class: &'static str,
    #[prop(optional)] label: Option<&'static str>,
) -> impl IntoView {
    let cls = if class.is_empty() {
        "icon".to_string()
    } else {
        format!("icon {class}")
    };
    view! {
        <svg
            class=cls
            viewBox="0 0 24 24"
            fill="none"
            stroke="currentColor"
            stroke-width="2"
            stroke-linecap="round"
            stroke-linejoin="round"
            aria-hidden=if label.is_some() { "false" } else { "true" }
            role=label.map(|_| "img")
            aria-label=label
            focusable="false"
        >
            {paths(name).iter().map(|d| view! { <path d=*d></path> }).collect_view()}
        </svg>
    }
}

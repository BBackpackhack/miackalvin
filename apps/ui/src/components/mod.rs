//! Design system. Every component styles itself purely through the theme
//! tokens in `styles/tokens.css`, so all themes apply automatically.

mod avatar;
mod button;
mod color_picker;
pub mod icons;
mod input;
mod misc;
pub mod modal;
mod popover;
pub mod settings_shell;
mod tabs;
mod toast;
mod toggle;

pub use avatar::{Avatar, status_class, status_label};
pub use button::{Button, IconButton, Size, Variant};
pub use color_picker::ColorPicker;
pub use icons::{Icon, IconName};
pub use input::{Input, Select, TextArea, unique_id};
pub use misc::{
    Badge, Divider, EmptyArt, EmptyIllustration, EmptyState, Keys, Logo, LogoMark, MessageSkeleton,
    ScrollArea, Skeleton, Spinner,
};
pub use modal::{ConfirmDialog, Modal, ModalSize};
pub use popover::{ContextMenuHost, ContextMenuState, Menu, MenuEntry, Popover, Tooltip, place};
pub use settings_shell::{SettingsMenuBar, SettingsPageBar};
pub use tabs::{TabItem, Tabs};
pub use toast::{Toast, ToastHost, ToastKind, Toaster};
pub use toggle::{Checkbox, Slider, Switch, SwitchRow};

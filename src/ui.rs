//! Colours, icons and buttons, matched to the SwiftServers panel.

use std::borrow::Cow;

use gpui::{
    Animation, AnimationExt, AnyElement, AssetSource, Div, Hsla, SharedString, Stateful, Svg,
    Transformation, div, linear_color_stop, linear_gradient, percentage, prelude::*, px, rgb, svg,
};

// Colours (the panel's design tokens)

pub fn canvas() -> Hsla {
    rgb(0x0d0d0d).into()
}
pub fn surface() -> Hsla {
    rgb(0x171717).into()
}
pub fn raised() -> Hsla {
    rgb(0x202020).into()
}
pub fn popover() -> Hsla {
    rgb(0x1c1c1c).into()
}
pub fn hover() -> Hsla {
    rgb(0x282828).into()
}
pub fn border() -> Hsla {
    rgb(0x2b2b2b).into()
}
pub fn border_strong() -> Hsla {
    rgb(0x3a3a3a).into()
}
pub fn text() -> Hsla {
    rgb(0xf5f5f5).into()
}
pub fn secondary() -> Hsla {
    rgb(0xbdbdbd).into()
}
pub fn muted() -> Hsla {
    rgb(0xa3a3a3).into()
}
pub fn faint() -> Hsla {
    rgb(0x8c8c8c).into()
}
pub fn dim() -> Hsla {
    rgb(0x737373).into()
}
pub fn label() -> Hsla {
    rgb(0x999999).into()
}
pub fn mint() -> Hsla {
    rgb(0x4dcda4).into()
}
pub fn mint_hover() -> Hsla {
    rgb(0x5dd9b0).into()
}
pub fn mint_bright() -> Hsla {
    rgb(0x7cffd4).into()
}
pub fn warning() -> Hsla {
    rgb(0xfbbf24).into()
}
pub fn danger() -> Hsla {
    rgb(0xf87171).into()
}
pub fn tint(colour: u32, alpha: f32) -> Hsla {
    let mut hsla: Hsla = rgb(colour).into();
    hsla.a = alpha;
    hsla
}

// Icons

macro_rules! icons {
    ($($name:literal),* $(,)?) => {
        /// Serves the bundled Lucide icons (ISC licence) to `svg().path(...)`.
        pub struct Assets;

        impl AssetSource for Assets {
            fn load(&self, path: &str) -> gpui::Result<Option<Cow<'static, [u8]>>> {
                Ok(match path {
                    $(concat!("icons/", $name, ".svg") => Some(Cow::Borrowed(include_bytes!(concat!("../assets/icons/", $name, ".svg")).as_slice())),)*
                    _ => None,
                })
            }

            fn list(&self, _: &str) -> gpui::Result<Vec<SharedString>> {
                Ok(vec![$(concat!("icons/", $name, ".svg").into()),*])
            }
        }
    };
}

icons!(
    "arrow-down",
    "arrow-down-to-line",
    "arrow-up",
    "box",
    "check",
    "chevron-down",
    "chevron-right",
    "circle-alert",
    "circle-check",
    "circle-stop",
    "circle-x",
    "copy",
    "cpu",
    "database",
    "file",
    "file-archive",
    "file-audio",
    "file-code",
    "file-code-2",
    "file-image",
    "file-json",
    "file-plus",
    "file-text",
    "file-video",
    "flask-conical",
    "folder",
    "folder-open",
    "folder-plus",
    "globe",
    "hard-drive",
    "key-round",
    "link-2",
    "loader-circle",
    "log-out",
    "memory-stick",
    "minus",
    "octagon-x",
    "panel-left",
    "pencil",
    "play",
    "refresh-cw",
    "rotate-cw",
    "search",
    "server",
    "settings-2",
    "sparkles",
    "square",
    "terminal",
    "trash-2",
    "triangle-alert",
    "users",
    "x",
);

pub fn icon(name: &'static str, size: f32, colour: Hsla) -> Svg {
    svg()
        .path(SharedString::from(format!("icons/{name}.svg")))
        .size(px(size))
        .flex_none()
        .text_color(colour)
}

/// A turning loader, for work in progress.
pub fn spinner(size: f32, colour: Hsla) -> AnyElement {
    icon("loader-circle", size, colour)
        .with_animation(
            "spinner",
            Animation::new(std::time::Duration::from_millis(900)).repeat(),
            |icon, turn| icon.with_transformation(Transformation::rotate(percentage(turn))),
        )
        .into_any_element()
}

/// Icon and tint for a file, by extension. Same choices as the panel's file manager.
pub fn file_icon(name: &str) -> (&'static str, Hsla) {
    let lower = name.to_lowercase();
    let ext = lower.rsplit_once('.').map(|(_, ext)| ext).unwrap_or("");
    let has = |list: &[&str]| list.contains(&ext);
    if lower.ends_with(".log.gz") || has(&["log", "txt", "md"]) {
        ("file-text", muted())
    } else if has(&["zip", "tar", "gz", "tgz", "rar", "7z", "zst", "bz2", "xz"]) {
        ("file-archive", rgb(0xc99773).into())
    } else if has(&[
        "jar",
        "class",
        "dat",
        "dat_old",
        "nbt",
        "mca",
        "mcr",
        "schem",
        "schematic",
        "litematic",
    ]) {
        ("box", rgb(0xc99773).into())
    } else if has(&["png", "jpg", "jpeg", "gif", "webp", "svg", "ico"]) {
        ("file-image", rgb(0xc3a0b7).into())
    } else if has(&["mp3", "wav", "ogg", "flac"]) {
        ("file-audio", rgb(0xc3a0b7).into())
    } else if has(&["mp4", "mkv", "webm", "mov"]) {
        ("file-video", rgb(0xc3a0b7).into())
    } else if has(&["db", "sqlite", "sql"]) {
        ("database", rgb(0x8eafc8).into())
    } else if has(&["key", "pem", "crt", "secret"]) {
        ("key-round", muted())
    } else if has(&[
        "properties",
        "yml",
        "yaml",
        "toml",
        "conf",
        "config",
        "cfg",
        "ini",
        "env",
    ]) {
        ("settings-2", rgb(0xb5a6db).into())
    } else if has(&["json", "json5", "mcmeta"]) {
        ("file-json", rgb(0x8eafc8).into())
    } else if has(&[
        "js",
        "jsx",
        "ts",
        "tsx",
        "java",
        "kt",
        "py",
        "php",
        "go",
        "rs",
        "rb",
        "lua",
        "html",
        "css",
        "scss",
        "xml",
        "sh",
        "bash",
        "bat",
        "cmd",
        "sk",
        "mcfunction",
    ]) {
        ("file-code-2", rgb(0x8eafc8).into())
    } else {
        ("file-text", muted())
    }
}

pub const FOLDER: u32 = 0xd7ba82;

/// The SwiftServers logo: the green gradient square with a server glyph.
pub fn logo_mark(size: f32) -> Div {
    div()
        .size(px(size))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded(px((size * 0.25).max(6.)))
        .bg(linear_gradient(
            135.,
            linear_color_stop(rgb(0x00d492), 0.),
            linear_color_stop(rgb(0x009f6e), 1.),
        ))
        .child(icon("server", size * 0.5, rgb(0xffffff).into()))
}

// Buttons: 8px corners, 13px medium labels

fn button(id: impl Into<SharedString>) -> Stateful<Div> {
    div()
        .id(gpui::ElementId::Name(id.into()))
        .h(px(32.))
        .px(px(14.))
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .gap(px(6.))
        .rounded(px(8.))
        .text_size(px(13.))
        .font_weight(gpui::FontWeight::MEDIUM)
        .cursor_pointer()
}

/// Mint button for the main action on a screen. Use one at most.
pub fn primary(id: impl Into<SharedString>, label: impl Into<SharedString>) -> Stateful<Div> {
    button(id)
        .bg(mint())
        .text_color(canvas())
        .hover(|style| style.bg(mint_hover()))
        .child(label.into())
}

/// Red button for something that can't be taken back in one click.
pub fn danger_button(id: impl Into<SharedString>, label: impl Into<SharedString>) -> Stateful<Div> {
    button(id)
        .bg(danger())
        .text_color(text())
        .hover(|style| style.opacity(0.9))
        .child(label.into())
}

#[derive(Clone, Copy, PartialEq)]
pub enum Tone {
    Primary,
    Secondary,
    Danger,
}

/// A button with an icon before its label.
pub fn action_button(
    id: impl Into<SharedString>,
    icon_name: &'static str,
    label: impl Into<SharedString>,
    tone: Tone,
    enabled: bool,
) -> Stateful<Div> {
    let (fill, ink, hover_fill) = match tone {
        Tone::Primary => (mint(), canvas(), mint_hover()),
        Tone::Secondary => (raised(), text(), hover()),
        Tone::Danger => (tint(0xf14c4c, 0.14), danger(), tint(0xf14c4c, 0.22)),
    };
    let mut button = button(id)
        .h(px(30.))
        .px(px(12.))
        .bg(fill)
        .text_color(ink)
        .when(tone == Tone::Secondary, |b| {
            b.border_1().border_color(border())
        })
        .child(if icon_name == "loader-circle" {
            spinner(14., ink)
        } else {
            icon(icon_name, 14., ink).into_any_element()
        })
        .child(label.into());
    if enabled {
        button = button.hover(move |style| style.bg(hover_fill));
    } else {
        button = button.opacity(0.45).cursor_default();
    }
    button
}

/// Grey button for everything else.
pub fn secondary_button(
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
) -> Stateful<Div> {
    button(id)
        .bg(raised())
        .border_1()
        .border_color(border())
        .text_color(text())
        .hover(|style| style.bg(hover()).border_color(border_strong()))
        .child(label.into())
}

/// Text-only button.
pub fn ghost(id: impl Into<SharedString>, label: impl Into<SharedString>) -> Stateful<Div> {
    button(id)
        .text_color(muted())
        .hover(|style| style.text_color(text()).bg(tint(0xffffff, 0.04)))
        .child(label.into())
}

/// A square icon button for toolbars.
pub fn icon_button(id: impl Into<SharedString>, name: &'static str) -> Stateful<Div> {
    div()
        .id(gpui::ElementId::Name(id.into()))
        .size(px(26.))
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .rounded(px(6.))
        .cursor_pointer()
        .hover(|style| style.bg(hover()))
        .child(icon(name, 15., faint()))
}

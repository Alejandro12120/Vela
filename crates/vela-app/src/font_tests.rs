//! Which font draws the characters that emoji fonts have too.

use rune::{Family, TextStyle, text::TextLayout};
use vela_terminal::imported::ImportedConfig;

use crate::{
    fonts,
    terminal::surface::TermPane,
    tests::{frames, runtime},
    theme::type_,
};

/// The ASCII characters that colour emoji fonts have glyphs for.
const SHARED: &str = "0123456789 #*";

fn with_family(family: String) -> TextStyle {
    let mut style = TextStyle::new(13., 400.);
    style.family = Family::Named(Box::leak(family.into_boxed_str()));
    style
}

/// Shapes with the fonts of a running app, once the emoji font has loaded.
fn text_is_not_drawn_with_the_emoji_font() {
    let dir = tempfile::tempdir().unwrap();
    let mut rt = runtime(dir.path(), vec![]);
    frames(&mut rt, 2);
    let mut family = |text: &str, style| {
        let layout = rt.text.layout_rich(text, &[], style, 1., None);
        rune::text::resolved_family_of(&TextLayout::Single(layout))
            .unwrap_or_else(|| panic!("nothing draws {text:?}"))
    };

    let missing = "Vela Missing Font";
    let config = ImportedConfig {
        family: missing.into(),
        ..Default::default()
    };
    let pane = TermPane::new(1, 1, &config, 13., std::sync::Arc::new(|| {}));
    let (sans, mono) = (fonts::UI, fonts::MONO_FALLBACK);
    for (name, style, embedded) in [
        ("interface", type_::BODY, sans),
        ("interface, medium", type_::BODY_MEDIUM, sans),
        ("monospace", type_::MONO_META, mono),
        ("terminal", pane.style(), mono),
        ("missing", with_family(fonts::mono_list(missing)), mono),
    ] {
        for emoji in ["\u{1f600}", "\u{1f680}", "1\u{fe0f}\u{20e3}"] {
            let family = family(emoji, style);
            assert!(family.contains("Emoji"), "{name}: {emoji} in {family}");
        }
        let letters = family("a", style);
        if cfg!(target_os = "linux") {
            assert_eq!(letters, embedded, "{name}");
        }
        for character in SHARED.chars() {
            let family = family(&character.to_string(), style);
            assert_eq!(family, letters, "{name}: {character:?}");
        }
    }
}

/// Runs in a process of its own, where fontconfig finds nothing but a colour
/// emoji font.
#[cfg(target_os = "linux")]
#[test]
fn text_is_not_drawn_with_the_only_installed_font_an_emoji_font() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().display();
    let fonts = dir.path().join("fonts");
    std::fs::create_dir(&fonts).unwrap();
    std::fs::write(
        fonts.join("emoji.ttf"),
        include_bytes!("../tests/fixtures/emoji.ttf"),
    )
    .unwrap();
    let config = dir.path().join("fonts.conf");
    std::fs::write(
        &config,
        format!(
            "<fontconfig><dir>{path}/fonts</dir><cachedir>{path}/cache</cachedir></fontconfig>"
        ),
    )
    .unwrap();
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["font_tests::only_an_emoji_font", "--exact", "--ignored"])
        .env("FONTCONFIG_FILE", config)
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(output.status.success(), "{stdout}");
    assert!(stdout.contains("1 passed"), "{stdout}");
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "text_is_not_drawn_with_the_only_installed_font_an_emoji_font runs it"]
fn only_an_emoji_font() {
    assert_eq!(crate::theme::monospace(), fonts::MONO_FALLBACK);
    text_is_not_drawn_with_the_emoji_font();
}

/// macOS and Windows always have their interface and emoji fonts.
#[cfg(not(target_os = "linux"))]
#[test]
fn text_is_not_drawn_with_the_system_emoji_font() {
    text_is_not_drawn_with_the_emoji_font();
}

//! Configuration → rendering inputs: theme selection, palette, fonts and
//! the derived `RenderOptions`. Pure and unit-testable except for the
//! font-installation probe (which needs GDI).

use turtle_tty_config::{Config, General};
use turtle_tty_render::{RenderOptions, TextQuality};
use turtle_tty_theme::{Palette, Theme, ThemeLibrary};

use crate::paths::AppPaths;

/// Fonts tried, in order, when `general.font_family` is unset.
pub const FONT_SEARCH_ORDER: &[&str] = &["Cascadia Mono", "Consolas", "Courier New"];

/// Segoe UI Symbol maps Powerline's private-use codes to unrelated glyphs.
/// Try the optional separator font first. Missing families are skipped by GDI probing.
pub const DEFAULT_FALLBACK_FONTS: &[&str] = &[
    "PowerlineExtraSymbols",
    "Segoe UI Symbol",
    "Microsoft YaHei UI",
    "Microsoft YaHei",
    "NSimSun",
    "SimSun",
    "Segoe UI Emoji",
];

/// The resolved look of the application (what the renderer and the tab
/// strip are drawn with).
#[derive(Clone, Debug)]
pub struct Look {
    /// The theme actually in effect (profile override → general → default).
    pub theme_name: String,
    pub theme: Theme,
    pub palette: Palette,
    pub font_family: String,
    pub font_size_pt: f32,
    pub dpi: u32,
}

/// Everything rendering needs from the configuration, with the app's own
/// defaults applied (pwsh-first shell search is turtle-tty-config's job).
pub fn resolve_look(
    config: &Config,
    library: &ThemeLibrary,
    theme_override: Option<&str>,
    dpi: u32,
    probe_font: &dyn Fn(&str) -> bool,
) -> Look {
    let general = &config.general;
    let theme_name = theme_override
        .map(str::to_string)
        .or_else(|| general.theme.clone())
        .unwrap_or_else(|| library.default().name.clone());
    let theme = library
        .get(&theme_name)
        .cloned()
        .unwrap_or_else(|| library.default().clone());
    let palette = Palette::from_theme(&theme);
    let font_family = general
        .font_family
        .clone()
        .filter(|f| !f.trim().is_empty())
        .unwrap_or_else(|| default_font_family(probe_font));
    Look {
        theme_name: theme.name.clone(),
        theme,
        palette,
        font_family,
        font_size_pt: general
            .font_size
            .filter(|pt| pt.is_finite())
            .unwrap_or(11.0)
            .clamp(4.0, 96.0),
        dpi,
    }
}

/// The default `RenderOptions` from the general settings.
pub fn render_options(general: &General, look: &Look) -> RenderOptions {
    let fallbacks = if general.fallback_fonts.is_empty() {
        DEFAULT_FALLBACK_FONTS
            .iter()
            .map(|s| s.to_string())
            .collect()
    } else {
        general.fallback_fonts.clone()
    };
    RenderOptions {
        font_family: look.font_family.clone(),
        bold_font: general.bold_font.clone(),
        italic_font: general.italic_font.clone(),
        bold_italic_font: general.bold_italic_font.clone(),
        font_size_pt: look.font_size_pt,
        quality: match general.font_quality {
            turtle_tty_config::FontQuality::ClearType => TextQuality::ClearType,
            turtle_tty_config::FontQuality::Grayscale => TextQuality::Grayscale,
            turtle_tty_config::FontQuality::Aliased => TextQuality::Aliased,
        },
        fallback_fonts: fallbacks,
        line_spacing: if general.line_spacing > 0.0 {
            general.line_spacing.min(4.0)
        } else {
            1.0
        },
        dpi: look.dpi,
        pad_x: i32::from(general.pad_x),
        pad_y: i32::from(general.pad_y),
    }
}

/// The first family of [`FONT_SEARCH_ORDER`] that GDI can actually provide
/// (probed by the caller), falling back to Consolas.
pub fn default_font_family(probe_font: &dyn Fn(&str) -> bool) -> String {
    FONT_SEARCH_ORDER
        .iter()
        .find(|f| probe_font(f))
        .map(|s| s.to_string())
        .unwrap_or_else(|| "Consolas".to_string())
}

/// Loads the configuration, creating a fresh file with a `local` profile
/// when there is nothing usable yet (a brand-new install).
pub fn load_or_create_config(paths: &AppPaths) -> Result<Config, String> {
    let path = paths.config_file();
    let mut config = Config::load_from(&path).map_err(|e| e.to_string())?.config;
    if config.profiles.is_empty() {
        let local = turtle_tty_config::Profile {
            kind: turtle_tty_config::ProfileKind::Local,
            ..Default::default()
        };
        // Preserve existing comments and settings, including unknown keys.
        turtle_tty_config::ConfigStore::add_profile(&path, "local", &local)
            .map_err(|e| e.to_string())?;
        turtle_tty_config::ConfigStore::set_general_value(&path, "default_profile", "local")
            .map_err(|e| e.to_string())?;
        config.profiles.insert("local".into(), local);
        config.general.default_profile = Some("local".into());
    }
    Ok(config)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn everything_installed(_family: &str) -> bool {
        true
    }

    fn fresh_config() -> Config {
        let mut config = Config::default();
        config.general.font_size = Some(13.0);
        config
    }

    #[test]
    fn theme_resolution_prefers_the_override() {
        let library = ThemeLibrary::load(std::path::Path::new(""));
        let config = fresh_config();
        let look = resolve_look(
            &config,
            &library,
            Some("Solarized Light"),
            96,
            &everything_installed,
        );
        assert_eq!(look.theme_name, "Solarized Light");
        // A dark theme by default: light text on a dark background.
        let look2 = resolve_look(&config, &library, None, 96, &everything_installed);
        assert!(look2.palette.background < 0x808080, "default theme is dark");
    }

    #[test]
    fn default_fallback_list_covers_symbols_and_cjk() {
        let general = General::default();
        let library = ThemeLibrary::load(std::path::Path::new(""));
        let look = resolve_look(&fresh_config(), &library, None, 96, &everything_installed);
        let opts = render_options(&general, &look);
        assert_eq!(
            opts.fallback_fonts,
            vec![
                "PowerlineExtraSymbols".to_string(),
                "Segoe UI Symbol".to_string(),
                "Microsoft YaHei UI".to_string(),
                "Microsoft YaHei".to_string(),
                "NSimSun".to_string(),
                "SimSun".to_string(),
                "Segoe UI Emoji".to_string(),
            ]
        );
    }

    #[test]
    fn font_family_detection_takes_the_first_installed() {
        let installed = |f: &str| f != "Cascadia Mono";
        assert_eq!(default_font_family(&installed), "Consolas");
        let none_installed = |_: &str| false;
        assert_eq!(
            default_font_family(&none_installed),
            "Consolas",
            "sane last resort"
        );
    }

    #[test]
    fn fresh_config_gets_a_local_profile() {
        let dir = std::env::temp_dir().join(format!("turtle-tty-cfg-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("mkdir");
        let paths = AppPaths {
            config_dir: dir.clone(),
            state_dir: dir.clone(),
            themes_dir: dir.join("themes"),
            pipe_name: "\\\\.\\pipe\\turtle-tty-test".into(),
            token_path: dir.join("token"),
        };
        let config = load_or_create_config(&paths).unwrap();
        assert_eq!(config.general.default_profile.as_deref(), Some("local"));
        assert!(config.profiles.contains_key("local"));
        assert!(paths.config_file().exists(), "config file written");
        let original = "# keep this\n[general]\nfont_size = 14.0\n";
        std::fs::write(paths.config_file(), original).unwrap();
        assert_eq!(
            load_or_create_config(&paths).unwrap().general.font_size,
            Some(14.0)
        );
        assert!(std::fs::read_to_string(paths.config_file())
            .unwrap()
            .starts_with("# keep this"));
        let invalid = "[broken\n";
        std::fs::write(paths.config_file(), invalid).unwrap();
        assert!(load_or_create_config(&paths).is_err());
        assert_eq!(
            std::fs::read_to_string(paths.config_file()).unwrap(),
            invalid
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}

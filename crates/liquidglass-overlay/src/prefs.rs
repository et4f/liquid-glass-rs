//! Windows accessibility and appearance preferences that affect glass rendering.
//!
//! [`SystemPreferences::query`] reads the user's current settings through public
//! APIs (no registry hooks or private interfaces):
//!
//! * **High contrast** — `SystemParametersInfoW(SPI_GETHIGHCONTRAST)`, flag
//!   `HCF_HIGHCONTRASTON`.
//! * **Transparency effects** — `HKCU\Software\Microsoft\Windows\CurrentVersion\
//!   Themes\Personalize\EnableTransparency` (absent = enabled).
//! * **Animation / UI effects** — `SPI_GETCLIENTAREAANIMATION` and `SPI_GETUIEFFECTS`.
//! * **App theme** — `AppsUseLightTheme` in the same key (absent = light).
//!
//! The high-level overlay uses these to degrade gracefully: when transparency is
//! off or high contrast is on, the glass becomes a solid panel filled with the
//! theme's window colour (high contrast: the system `COLOR_WINDOW` colour, no
//! shadow); when animations are off, pacing never enters its continuous phase.
//! Backdrop capture keeps running only when the panel actually needs redrawing in
//! the reduced-transparency case (the solid fill does not depend on the backdrop).

use std::ffi::c_void;
use std::mem::size_of;

use windows::core::{PCWSTR, PWSTR};
use windows::Win32::Foundation::{COLORREF, FALSE, TRUE};
use windows::Win32::Graphics::Gdi::{GetSysColor, COLOR_WINDOW};
use windows::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_DWORD};
use windows::Win32::UI::Accessibility::{HIGHCONTRASTW, HIGHCONTRASTW_FLAGS};
use windows::Win32::UI::WindowsAndMessaging::{
    SystemParametersInfoW, SPI_GETCLIENTAREAANIMATION, SPI_GETHIGHCONTRAST, SPI_GETUIEFFECTS,
    SYSTEM_PARAMETERS_INFO_ACTION, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS,
};

const PERSONALIZE_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize";
const HCF_HIGHCONTRASTON: u32 = 0x0000_0001;

/// A snapshot of the Windows preferences that influence how glass is drawn.
///
/// Plain data (no handles), cheap to copy and compare; re-query with
/// [`SystemPreferences::query`] after `WM_SETTINGCHANGE` / `WM_THEMECHANGED`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct SystemPreferences {
    /// High contrast is on (`HCF_HIGHCONTRASTON`).
    pub high_contrast: bool,
    /// "Transparency effects" is on (`EnableTransparency != 0`; missing = on).
    pub transparency_enabled: bool,
    /// Client-area animations are enabled (`SPI_GETCLIENTAREAANIMATION`).
    pub animations_enabled: bool,
    /// System UI effects are enabled (`SPI_GETUIEFFECTS`).
    pub ui_effects_enabled: bool,
    /// Apps use the light theme (`AppsUseLightTheme != 0`; missing = light).
    pub light_theme: bool,
}

impl Default for SystemPreferences {
    fn default() -> Self {
        Self {
            high_contrast: false,
            transparency_enabled: true,
            animations_enabled: true,
            ui_effects_enabled: true,
            light_theme: true,
        }
    }
}

impl SystemPreferences {
    /// Read the current preferences. Never fails: a setting that cannot be read
    /// keeps its conventional default (transparency/animation on, light theme,
    /// high contrast off), so a broken query never turns the glass opaque or
    /// disables animation by accident.
    pub fn query() -> Self {
        let high_contrast = query_high_contrast().unwrap_or(false);
        let transparency_enabled = reg_dword(PERSONALIZE_KEY, "EnableTransparency")
            .map(|v| v != 0)
            .unwrap_or(true);
        let light_theme = reg_dword(PERSONALIZE_KEY, "AppsUseLightTheme")
            .map(|v| v != 0)
            .unwrap_or(true);
        let animations_enabled = spi_bool(SPI_GETCLIENTAREAANIMATION).unwrap_or(true);
        let ui_effects_enabled = spi_bool(SPI_GETUIEFFECTS).unwrap_or(true);
        Self {
            high_contrast,
            transparency_enabled,
            animations_enabled,
            ui_effects_enabled,
            light_theme,
        }
    }

    /// True when the panel should be drawn as an opaque solid instead of live
    /// glass: high contrast is on, or transparency effects are turned off.
    pub fn reduced_transparency(&self) -> bool {
        self.high_contrast || !self.transparency_enabled
    }

    /// True when motion should be reduced: client animations off or UI effects off.
    pub fn reduce_motion(&self) -> bool {
        !self.animations_enabled || !self.ui_effects_enabled
    }

    /// Solid fill colour (linear RGB, the working space of the glass shader) for
    /// the reduced-transparency fallback.
    ///
    /// * High contrast: the system `COLOR_WINDOW` colour, so the panel matches the
    ///   user's high-contrast theme.
    /// * Transparency off: a neutral surface in the app's theme (dark `#202020`
    ///   or light `#F3F3F3`), matching Fluent's solid material.
    pub fn solid_panel_linear(&self) -> [f32; 3] {
        if self.high_contrast {
            let c: COLORREF = COLORREF(unsafe { GetSysColor(COLOR_WINDOW) });
            let r = (c.0 & 0xff) as u8;
            let g = ((c.0 >> 8) & 0xff) as u8;
            let b = ((c.0 >> 16) & 0xff) as u8;
            [srgb8_to_linear(r), srgb8_to_linear(g), srgb8_to_linear(b)]
        } else if self.light_theme {
            [0.895, 0.895, 0.895]
        } else {
            [0.014, 0.014, 0.014]
        }
    }
}

fn srgb8_to_linear(v: u8) -> f32 {
    let s = v as f32 / 255.0;
    if s <= 0.04045 {
        s / 12.92
    } else {
        ((s + 0.055) / 1.055).powf(2.4)
    }
}

fn query_high_contrast() -> Option<bool> {
    let mut hc = HIGHCONTRASTW {
        cbSize: size_of::<HIGHCONTRASTW>() as u32,
        dwFlags: HIGHCONTRASTW_FLAGS(0),
        lpszDefaultScheme: PWSTR::null(),
    };
    let ok = unsafe {
        SystemParametersInfoW(
            SPI_GETHIGHCONTRAST,
            hc.cbSize,
            Some(&mut hc as *mut HIGHCONTRASTW as *mut c_void),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
    }
    .is_ok();
    ok.then_some((hc.dwFlags.0 & HCF_HIGHCONTRASTON) != 0)
}

fn spi_bool(action: SYSTEM_PARAMETERS_INFO_ACTION) -> Option<bool> {
    let mut value = FALSE;
    let ok = unsafe {
        SystemParametersInfoW(
            action,
            0,
            Some(&mut value as *mut windows::core::BOOL as *mut c_void),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
    }
    .is_ok();
    ok.then(|| value == TRUE)
}

fn reg_dword(subkey: &str, name: &str) -> Option<u32> {
    let subkey: Vec<u16> = subkey.encode_utf16().chain(std::iter::once(0)).collect();
    let name: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
    let mut value = 0u32;
    let mut size = size_of::<u32>() as u32;
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            PCWSTR(subkey.as_ptr()),
            PCWSTR(name.as_ptr()),
            RRF_RT_REG_DWORD,
            None,
            Some(&mut value as *mut u32 as *mut c_void),
            Some(&mut size),
        )
    };
    (status.0 == 0).then_some(value)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_are_transparent_and_animated() {
        let p = SystemPreferences::default();
        assert!(!p.reduced_transparency());
        assert!(!p.reduce_motion());
    }

    #[test]
    fn high_contrast_or_transparency_off_reduces_transparency() {
        let p = SystemPreferences {
            high_contrast: true,
            ..Default::default()
        };
        assert!(p.reduced_transparency());
        let p = SystemPreferences {
            transparency_enabled: false,
            ..Default::default()
        };
        assert!(p.reduced_transparency());
    }

    #[test]
    fn motion_flags_are_independent() {
        let p = SystemPreferences {
            animations_enabled: false,
            ..Default::default()
        };
        assert!(p.reduce_motion());
        let p = SystemPreferences {
            ui_effects_enabled: false,
            ..Default::default()
        };
        assert!(p.reduce_motion());
        assert!(!SystemPreferences::default().reduce_motion());
    }

    #[test]
    fn solid_colours_are_theme_dependent_and_in_range() {
        let dark = SystemPreferences {
            transparency_enabled: false,
            light_theme: false,
            ..Default::default()
        }
        .solid_panel_linear();
        let light = SystemPreferences {
            transparency_enabled: false,
            light_theme: true,
            ..Default::default()
        }
        .solid_panel_linear();
        assert!(dark.iter().all(|&c| (0.0..=1.0).contains(&c)));
        assert!(light.iter().all(|&c| (0.0..=1.0).contains(&c)));
        assert!(light[0] > dark[0]);
    }

    #[test]
    fn srgb_conversion_matches_endpoints() {
        assert_eq!(srgb8_to_linear(0), 0.0);
        assert!((srgb8_to_linear(255) - 1.0).abs() < 1e-6);
    }

    #[test]
    fn query_returns_consistent_values() {
        // Only checks the query never fails and fields are well-formed; the actual
        // values depend on the machine's settings.
        let p = SystemPreferences::query();
        let _ = (p.high_contrast, p.light_theme, p.solid_panel_linear());
    }
}

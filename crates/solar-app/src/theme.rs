//! Solar Liquid Glass & Apple HIG design tokens.
//!
//! Translucent macOS vibrancy surfaces paired with subtle optical specular highlights
//! (inset top rim + vertical sheen + ambient shadow), crisp neutral ink ramps for both
//! Dark and Light modes, and Solar's signature amber accent.

use std::time::Duration;

use gpui::{
    Background, BoxShadow, Hsla, Pixels, WindowAppearance, linear_color_stop, linear_gradient, px,
    rgb, rgba,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThemeMode {
    Dark,
    Light,
}

impl ThemeMode {
    pub fn from_appearance(appearance: WindowAppearance) -> Self {
        match appearance {
            WindowAppearance::Light | WindowAppearance::VibrantLight => Self::Light,
            _ => Self::Dark,
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct SolarTheme {
    #[allow(dead_code)]
    pub mode: ThemeMode,

    // Vibrant translucent Liquid Glass shells (sit over WindowBackgroundAppearance::Blurred)
    pub chrome_glass: Hsla,
    pub sidebar_glass: Hsla,
    pub overlay_glass: Hsla,

    // Optical glass pill gradient stops & specular highlights
    pub glass_fill_top: Hsla,
    pub glass_fill_bottom: Hsla,
    pub glass_specular: Hsla,
    pub glass_shadow: Hsla,
    pub popover_shadow: Hsla,

    // Semantic surfaces
    pub surface_bg: Hsla,
    pub card_bg: Hsla,
    pub input_bg: Hsla,
    pub hover_bg: Hsla,
    pub viewport_bg: Hsla,

    // Hairlines
    pub border: Hsla,
    pub border_subtle: Hsla,
    pub border_strong: Hsla,

    // Solar accent — amber, calibrated for WCAG AA contrast in both Dark and Light modes.
    pub accent: Hsla,
    pub accent_soft: Hsla,
    pub accent_text: Hsla,
    pub accent_ink: Hsla,
    pub selection_bg: Hsla,

    pub success: Hsla,
    pub success_soft: Hsla,
    pub danger: Hsla,
    pub danger_soft: Hsla,

    pub text_primary: Hsla,
    pub text_secondary: Hsla,
    pub text_muted: Hsla,
}

impl SolarTheme {
    pub fn dark() -> Self {
        Self {
            mode: ThemeMode::Dark,
            // Deep obsidian translucent glass over macOS desktop blur
            chrome_glass: rgba(0x14_14_17_C8).into(),
            sidebar_glass: rgba(0x1B_1B_1F_D8).into(),
            overlay_glass: rgba(0x20_20_25_EB).into(),

            glass_fill_top: rgba(0xFF_FF_FF_16).into(),
            glass_fill_bottom: rgba(0xFF_FF_FF_09).into(),
            glass_specular: rgba(0xFF_FF_FF_22).into(),
            glass_shadow: rgba(0x00_00_00_3A).into(),
            popover_shadow: rgba(0x00_00_00_62).into(),

            surface_bg: rgba(0x1A_1A_1E_E6).into(),
            card_bg: rgba(0x25_25_2A_CC).into(),
            input_bg: rgba(0xFF_FF_FF_0E).into(),
            hover_bg: rgba(0xFF_FF_FF_14).into(),
            viewport_bg: rgb(0x11_11_13).into(),

            border: rgba(0xFF_FF_FF_15).into(),
            border_subtle: rgba(0xFF_FF_FF_0C).into(),
            border_strong: rgba(0xFF_FF_FF_29).into(),

            accent: rgb(0xF5_A9_39).into(),
            accent_soft: rgba(0xF5_A9_39_24).into(),
            accent_text: rgb(0xFC_C7_71).into(),
            accent_ink: rgb(0x14_14_16).into(),
            selection_bg: rgba(0xF5_A9_39_4A).into(),

            success: rgb(0x3D_C1_68).into(),
            success_soft: rgba(0x3D_C1_68_22).into(),
            danger: rgb(0xFF_54_5D).into(),
            danger_soft: rgba(0xFF_54_5D_22).into(),

            text_primary: rgb(0xF8_F8_FA).into(),
            text_secondary: rgb(0xA6_A6_B0).into(),
            text_muted: rgb(0x73_73_7D).into(),
        }
    }

    pub fn light() -> Self {
        Self {
            mode: ThemeMode::Light,
            // Frosted macOS Tahoe alabaster glass over live desktop vibrancy
            chrome_glass: rgba(0xF3_F3_F6_C4).into(),
            sidebar_glass: rgba(0xFF_FF_FF_D4).into(),
            overlay_glass: rgba(0xFF_FF_FF_EC).into(),

            glass_fill_top: rgba(0xFF_FF_FF_EE).into(),
            glass_fill_bottom: rgba(0xF5_F5_F8_D8).into(),
            glass_specular: rgba(0xFF_FF_FF_E6).into(),
            glass_shadow: rgba(0x00_00_00_12).into(),
            popover_shadow: rgba(0x00_00_00_22).into(),

            surface_bg: rgba(0xFF_FF_FF_E0).into(),
            card_bg: rgba(0xFF_FF_FF_CC).into(),
            input_bg: rgba(0x00_00_00_09).into(),
            hover_bg: rgba(0x00_00_00_0C).into(),
            viewport_bg: rgb(0xF8_F8_FA).into(),

            border: rgba(0x00_00_00_12).into(),
            border_subtle: rgba(0x00_00_00_0A).into(),
            border_strong: rgba(0x00_00_00_22).into(),

            // Accessible warm amber calibrated for high contrast on frosted light glass
            accent: rgb(0xC6_74_0C).into(),
            accent_soft: rgba(0xC6_74_0C_1A).into(),
            accent_text: rgb(0x96_52_04).into(),
            accent_ink: rgb(0xFF_FF_FF).into(),
            selection_bg: rgba(0xC6_74_0C_34).into(),

            success: rgb(0x21_8A_46).into(),
            success_soft: rgba(0x21_8A_46_18).into(),
            danger: rgb(0xC9_2A_35).into(),
            danger_soft: rgba(0xC9_2A_35_18).into(),

            text_primary: rgb(0x16_16_18).into(),
            text_secondary: rgb(0x5A_5A_66).into(),
            text_muted: rgb(0x88_88_94).into(),
        }
    }

    pub fn for_mode(mode: ThemeMode) -> Self {
        match mode {
            ThemeMode::Dark => Self::dark(),
            ThemeMode::Light => Self::light(),
        }
    }

    // --------------------------------------------------------- Liquid Glass materials

    /// Subtle top-to-bottom optical sheen for Liquid Glass capsules and active pills.
    pub fn glass_pill_bg(&self) -> Background {
        linear_gradient(
            180.0,
            linear_color_stop(self.glass_fill_top, 0.0),
            linear_color_stop(self.glass_fill_bottom, 1.0),
        )
    }

    /// Top specular rim highlight (inset) + soft outer elevation shadow for Liquid Glass pills.
    pub fn glass_pill_shadow(&self) -> Vec<BoxShadow> {
        vec![
            BoxShadow::new(px(0.0), px(1.0), self.glass_specular).inset(),
            BoxShadow::new(px(0.0), px(2.0), self.glass_shadow).blur_radius(px(8.0)),
        ]
    }

    /// Floating glass popover shadow (Find Bar, Downloads tray).
    pub fn glass_popover_shadow(&self) -> Vec<BoxShadow> {
        vec![
            BoxShadow::new(px(0.0), px(1.0), self.glass_specular).inset(),
            BoxShadow::new(px(0.0), px(10.0), self.popover_shadow).blur_radius(px(28.0)),
        ]
    }

    /// Floating glass panel shadow (Agent Inspector sidebar & framed viewport).
    pub fn glass_panel_shadow(&self) -> Vec<BoxShadow> {
        vec![
            BoxShadow::new(px(0.0), px(1.0), self.glass_specular).inset(),
            BoxShadow::new(px(0.0), px(4.0), self.glass_shadow).blur_radius(px(16.0)),
        ]
    }

    // --------------------------------------------------------- Apple HIG radii & motion

    pub fn radius_xs(&self) -> Pixels {
        Pixels::from(5.0)
    }
    pub fn radius_sm(&self) -> Pixels {
        Pixels::from(7.0)
    }
    pub fn radius_md(&self) -> Pixels {
        Pixels::from(10.0)
    }
    pub fn radius_lg(&self) -> Pixels {
        Pixels::from(12.0)
    }
    pub fn radius_xl(&self) -> Pixels {
        Pixels::from(16.0)
    }
    pub fn radius_pill(&self) -> Pixels {
        Pixels::from(999.0)
    }

    #[allow(dead_code)]
    pub fn motion_fast() -> Duration {
        Duration::from_millis(120)
    }
    #[allow(dead_code)]
    pub fn motion_base() -> Duration {
        Duration::from_millis(180)
    }
    #[allow(dead_code)]
    pub fn motion_slow() -> Duration {
        Duration::from_millis(280)
    }

    #[allow(dead_code)]
    pub fn ease_out(t: f32) -> f32 {
        if t >= 1.0 {
            1.0
        } else {
            1.0 - 2f32.powf(-10.0 * t)
        }
    }

    pub fn control_tint(&self) -> Hsla {
        self.text_secondary
    }
}

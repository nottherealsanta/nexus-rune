//! Shared spatial vocabulary for Rune surfaces and controls (logical pixels).

pub const SPACE_1: f32 = 4.0;
pub const SPACE_2: f32 = 8.0;
pub const SPACE_3: f32 = 12.0;
pub const SPACE_4: f32 = 16.0;
pub const SPACE_6: f32 = 24.0;

/// Corners (`[shape]` in `nexus-interface` `theme.toml`, explained in Nexus Prime's `DESIGN.md`).
/// Tiles, chips, list rows, small icon buttons and command blocks.
pub const RADIUS_SMALL: f32 = 4.0;
/// Buttons and fields, Mic and Send.
pub const RADIUS_CONTROL: f32 = 5.0;
pub const RADIUS_CARD: f32 = 6.0;
/// The message box.
pub const RADIUS_MESSAGE: f32 = 8.0;
pub const RADIUS_PILL: f32 = 999.0;

pub const HEIGHT_COMPACT: f32 = 32.0;
pub const HEIGHT_ROW: f32 = 36.0;
pub const HEIGHT_TOUCH: f32 = 44.0;
pub const POPOVER_PADDING: f32 = SPACE_2;
pub const CARD_PADDING: f32 = SPACE_4;

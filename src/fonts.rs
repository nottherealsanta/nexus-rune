//! Rune's bundled faces: Allo for interface and prose, OpenMono for code and terminals.
//!
//! The static faces carry the weights the UI asks for (400, 500, 700 and Italic), so every
//! weight maps to a real file rather than a synthesized one. Provenance, licences and the
//! OpenMono subset ranges are in `assets/fonts/README.md`.

/// The sans slot's faces, in weight order.
pub const SANS: &str = "Allo";

/// The mono slot's faces, in weight order.
pub const MONO: &str = "OpenMono";

/// Every bundled face. Allo is unchanged; OpenMono is subset to the ranges in the README.
pub const FONTS: &[&[u8]] = &[
    include_bytes!("../assets/fonts/Allo-Regular.otf"),
    include_bytes!("../assets/fonts/Allo-Medium.otf"),
    include_bytes!("../assets/fonts/Allo-Bold.otf"),
    include_bytes!("../assets/fonts/Allo-Oblique.otf"),
    include_bytes!("../assets/fonts/OpenMono-Regular.ttf"),
    include_bytes!("../assets/fonts/OpenMono-Medium.ttf"),
    include_bytes!("../assets/fonts/OpenMono-Bold.ttf"),
    include_bytes!("../assets/fonts/OpenMono-Italic.ttf"),
];

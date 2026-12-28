use crate::rgb::RGB;
use serde::{Deserialize, Serialize};

/// Represents an operating mode of the LED cycling engine.
#[derive(PartialEq, Eq, Clone, Copy, Debug, Deserialize, Serialize)]
pub enum LedMode {
    Solid(RGB),
    Fade(RGB, RGB),
    Rainbow,
    Off,
}

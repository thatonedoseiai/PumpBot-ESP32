use crate::{lang::Lang, Theme, ledmode::LedMode};
use littlefs2::fs::Filesystem;
use serde::{Deserialize, Serialize};
use serde_json::{from_str, to_string};
use flash_storage::PbFlashStorage;
use littlefs2::path;
use littlefs2::path::Path;
use core::fmt;
use core::str::Utf8Error;

const SAVE_FILE_PATH: &Path = path!("/settings.json");

#[derive(Debug)]
pub enum SaveFileError {
    FSError(littlefs2::io::Error),
    FormatError(serde_json::Error),
    Utf8Error(Utf8Error),
}

impl From<littlefs2::io::Error> for SaveFileError {
    fn from(val: littlefs2::io::Error) -> SaveFileError {
        Self::FSError(val)
    }
}

impl From<serde_json::Error> for SaveFileError {
    fn from(val: serde_json::Error) -> SaveFileError {
        Self::FormatError(val)
    }
}

impl From<Utf8Error> for SaveFileError {
    fn from(val: Utf8Error) -> SaveFileError {
        Self::Utf8Error(val)
    }
}

impl core::error::Error for SaveFileError { }
impl fmt::Display for SaveFileError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SaveFileError::FSError(e) => write!(f, "FS error! {:?}", e),
            SaveFileError::FormatError(e) => write!(f, "format error! {}", e),
            SaveFileError::Utf8Error(e) => write!(f, "utf8 error! {}", e),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SaveFile {
    pub lang: Lang,
    pub theme: Theme,
    pub brightness: u8,
    pub led_brightness: u8,
    pub led_speed: u64,
    pub led_mode: LedMode,
}

type FS = Filesystem<'static, PbFlashStorage<'static>>;

impl SaveFile {
    pub fn load(f: &FS) -> Result<Self, SaveFileError> {
        let bytes = f.read::<256>(SAVE_FILE_PATH)?;
        let contents = str::from_utf8(&bytes)?;
        Ok(from_str(contents)?)
    }

    pub fn exists(f: &FS) -> bool {
        f.exists(SAVE_FILE_PATH)
    }

    pub fn save(&self, f: &FS) -> Result<(), SaveFileError> {
        let serialized = to_string(&self)?;
        f.write(SAVE_FILE_PATH, &serialized.into_bytes())?;
        Ok(())
    }

    pub fn remove(f: &FS) -> Result<(), SaveFileError> {
        f.remove(SAVE_FILE_PATH)?;
        Ok(())
    }
}
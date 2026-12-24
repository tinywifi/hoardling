use std::fmt;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OcrError {
    NoLanguage,
    BadImage,
    Failed(String),
}

impl fmt::Display for OcrError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            OcrError::NoLanguage => write!(
                f,
                "no language is installed for reading text; add one in the system language settings"
            ),
            OcrError::BadImage => {
                write!(f, "the image could not be read, or it is too large to scan")
            }
            OcrError::Failed(message) => write!(f, "reading text from the image failed: {message}"),
        }
    }
}

impl std::error::Error for OcrError {}

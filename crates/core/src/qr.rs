use qrcode::{EcLevel, QrCode, types::QrError};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TooLong;

impl std::fmt::Display for TooLong {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("this text is too long for a QR code")
    }
}

impl std::error::Error for TooLong {}

/// A square grid of modules, row by row, without the quiet zone.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Qr {
    pub size: usize,
    pub dark: Vec<bool>,
}

pub fn qr(text: &str) -> Result<Qr, TooLong> {
    let code = match QrCode::with_error_correction_level(text, EcLevel::M) {
        Err(QrError::DataTooLong) => QrCode::with_error_correction_level(text, EcLevel::L),
        other => other,
    }
    .map_err(|_| TooLong)?;
    let size = code.width();
    let dark = code
        .to_colors()
        .into_iter()
        .map(|c| c == qrcode::Color::Dark)
        .collect();
    Ok(Qr { size, dark })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn qr_is_square() {
        let code = qr("https://example.com").unwrap();
        assert!(code.size >= 21);
        assert_eq!(code.dark.len(), code.size * code.size);
        assert!(code.dark.iter().any(|&d| d));
    }

    #[test]
    fn medium_correction_comes_first() {
        // 16 bytes need version 2 (25 modules) at level M, and fit version 1 (21) at L.
        assert_eq!(qr(&"a".repeat(16)).unwrap().size, 25);
    }

    #[test]
    fn qr_too_long() {
        assert_eq!(qr(&"a".repeat(4000)), Err(TooLong));
        assert_eq!(TooLong.to_string(), "this text is too long for a QR code");
    }

    #[test]
    fn falls_back_to_low_correction() {
        // fits version 40 at level L (2953 bytes) but not at M (2331)
        assert!(qr(&"a".repeat(2500)).is_ok());
    }
}

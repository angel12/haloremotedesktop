//! TOTP enrolment QR codes, rendered server-side as inline SVG.

use halo_server_auth::{otpauth_uri, TotpSecret};
use qrcode::render::svg;
use qrcode::{EcLevel, QrCode};

/// `text` as an inline `<svg>` element (no XML prolog), or `None` if it's
/// too long for a QR code.
pub fn qr_svg(text: &str) -> Option<String> {
    let code = QrCode::with_error_correction_level(text.as_bytes(), EcLevel::M).ok()?;
    let image = code
        .render::<svg::Color<'_>>()
        .min_dimensions(200, 200)
        .quiet_zone(true)
        .build();
    let start = image.find("<svg")?;
    Some(image[start..].to_string())
}

/// What the setup and invite pages show for a new TOTP secret: the QR of its
/// `otpauth://` URI, the key in groups of four for typing, and the key as
/// carried in the form's hidden field.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TotpView {
    pub qr_svg: String,
    pub grouped: String,
    pub secret: String,
}

impl TotpView {
    pub fn new(username: &str, secret: &TotpSecret) -> TotpView {
        let base32 = secret.to_base32();
        let grouped = base32
            .as_bytes()
            .chunks(4)
            .map(|chunk| String::from_utf8_lossy(chunk).into_owned())
            .collect::<Vec<_>>()
            .join(" ");
        TotpView {
            qr_svg: qr_svg(&otpauth_uri("Halo", username, secret)).unwrap_or_default(),
            grouped,
            secret: base32,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_inline_svg() {
        let svg = qr_svg("otpauth://totp/Halo:ada?secret=ABC").unwrap();
        assert!(svg.starts_with("<svg xmlns=\"http://www.w3.org/2000/svg\""));
        assert!(svg.ends_with("</svg>"));
        assert!(qr_svg(&"x".repeat(5000)).is_none());
    }

    #[test]
    fn groups_the_key_for_typing() {
        let secret = TotpSecret::from_bytes(vec![0; 20]).unwrap();
        let view = TotpView::new("ada", &secret);
        assert_eq!(view.secret, "A".repeat(32));
        assert_eq!(view.grouped, ["AAAA"; 8].join(" "));
        assert!(view.qr_svg.starts_with("<svg"));
    }
}

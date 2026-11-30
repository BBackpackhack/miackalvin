//! QR codes rendered as a single SVG path (no `innerHTML`).

/// `(modules per side, path data)` for `<path d=…>` with a 1-unit grid.
pub fn qr_path(data: &str) -> Option<(usize, String)> {
    let code = qrcode::QrCode::with_error_correction_level(data, qrcode::EcLevel::M).ok()?;
    let w = code.width();
    let colors = code.to_colors();
    let mut d = String::with_capacity(w * w * 4);
    for y in 0..w {
        let mut x = 0;
        while x < w {
            if colors[y * w + x] == qrcode::Color::Dark {
                // merge horizontal runs into one rectangle
                let start = x;
                while x < w && colors[y * w + x] == qrcode::Color::Dark {
                    x += 1;
                }
                d.push_str(&format!("M{start} {y}h{}v1h-{}z", x - start, x - start));
            } else {
                x += 1;
            }
        }
    }
    Some((w, d))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_otpauth_url() {
        let (w, d) = qr_path("otpauth://totp/Miackalvin:alice?secret=JBSWY3DPEHPK3PXP").unwrap();
        assert!(w >= 21 && (w - 21) % 4 == 0, "valid QR size {w}");
        assert!(
            d.starts_with("M0 0h7v1h-7z"),
            "finder pattern top row: {}",
            &d[..20]
        );
        assert!(
            d.chars()
                .all(|c| c.is_ascii_digit() || "Mhvz -".contains(c))
        );
    }
}

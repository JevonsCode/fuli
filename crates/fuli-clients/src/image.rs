//! Image attachments as base64 for clients that take real images.

/// Images above this size are not attached.
const MAX_IMAGE_BYTES: usize = 5 * 1024 * 1024;

/// `(mime type, base64 data)` of an image file of at most 5 MB.
pub(crate) fn read_image(path: &str) -> Option<(&'static str, String)> {
    let bytes = std::fs::read(path)
        .ok()
        .filter(|b| b.len() <= MAX_IMAGE_BYTES)?;
    let l = path.to_lowercase();
    let mime = if l.ends_with(".png") {
        "image/png"
    } else if l.ends_with(".gif") {
        "image/gif"
    } else if l.ends_with(".webp") {
        "image/webp"
    } else {
        "image/jpeg"
    };
    Some((mime, base64(&bytes)))
}

pub(crate) fn base64(bytes: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b = [
            chunk[0],
            *chunk.get(1).unwrap_or(&0),
            *chunk.get(2).unwrap_or(&0),
        ];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        out.push(T[(n >> 18) as usize & 63] as char);
        out.push(T[(n >> 12) as usize & 63] as char);
        out.push(if chunk.len() > 1 {
            T[(n >> 6) as usize & 63] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            T[n as usize & 63] as char
        } else {
            '='
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::TempDir;

    #[test]
    fn base64_matches_known_values() {
        assert_eq!(base64(b""), "");
        assert_eq!(base64(b"f"), "Zg==");
        assert_eq!(base64(b"fo"), "Zm8=");
        assert_eq!(base64(b"foobar"), "Zm9vYmFy");
    }

    #[test]
    fn images_carry_their_mime_type() {
        let tmp = TempDir::new("img");
        let p = tmp.path().join("a.PNG");
        std::fs::write(&p, b"fo").unwrap();
        assert_eq!(
            read_image(p.to_str().unwrap()),
            Some(("image/png", "Zm8=".to_string()))
        );
        assert!(read_image(tmp.path().join("missing.png").to_str().unwrap()).is_none());
    }
}

//! Text encoding detection and loss-aware conversion.
use encoding_rs::{Encoding, UTF_16BE, UTF_16LE, UTF_8};

/// Detected encoding, confidence, and leading byte-order mark length.
pub struct Detected {
    /// Encoding selected for decoding.
    pub encoding: &'static Encoding,
    /// Whether detection is confident.
    pub confident: bool,
    /// Number of bytes occupied by the byte-order mark.
    pub bom_len: usize,
}

/// Resolve a standard encoding label.
pub fn by_label(label: &str) -> Option<&'static Encoding> {
    Encoding::for_label(label.trim().as_bytes())
}

/// Extract a declared HTML encoding from the first 1024 bytes.
pub fn html_encoding(bytes: &[u8]) -> Option<&'static Encoding> {
    let head = String::from_utf8_lossy(&bytes[..bytes.len().min(1024)]).to_ascii_lowercase();
    for tag in head.split('<').skip(1) {
        let tag = tag.split('>').next().unwrap_or("");
        if !tag.trim_start().starts_with("meta") {
            continue;
        }
        if let Some(pos) = tag.find("charset") {
            let rest = tag[pos + 7..].trim_start();
            let Some(rest) = rest.strip_prefix('=') else {
                continue;
            };
            let rest = rest.trim_start().trim_start_matches(['\'', '"']);
            let label = rest
                .split(|c: char| {
                    c.is_ascii_whitespace() || matches!(c, '\'' | '"' | ';' | '/' | '>')
                })
                .next()
                .unwrap_or("");
            if let Some(enc) = by_label(label) {
                return Some(enc);
            }
        }
    }
    None
}

/// Detect a text encoding, honoring BOMs and HTML declarations.
pub fn detect(bytes: &[u8], is_html: bool) -> Detected {
    if let Some((encoding, bom_len)) = Encoding::for_bom(bytes) {
        return Detected {
            encoding,
            confident: true,
            bom_len,
        };
    }
    let sample = &bytes[..bytes.len().min(8000)];
    let pairs = sample.len() / 2;
    if pairs >= 2 {
        let even = sample
            .as_chunks::<2>()
            .0
            .iter()
            .filter(|p| p[0] == 0)
            .count();
        let odd = sample
            .as_chunks::<2>()
            .0
            .iter()
            .filter(|p| p[1] == 0)
            .count();
        if odd * 3 >= pairs && even * 10 < pairs {
            return Detected {
                encoding: UTF_16LE,
                confident: true,
                bom_len: 0,
            };
        }
        if even * 3 >= pairs && odd * 10 < pairs {
            return Detected {
                encoding: UTF_16BE,
                confident: true,
                bom_len: 0,
            };
        }
    }
    if is_html {
        if let Some(encoding) = html_encoding(bytes) {
            return Detected {
                encoding,
                confident: true,
                bom_len: 0,
            };
        }
    }
    // A sample cut from a larger file may end mid-character; an incomplete
    // trailing sequence (`error_len() == None`) still counts as valid UTF-8.
    if std::str::from_utf8(bytes).map_or_else(|e| e.error_len().is_none(), |_| true) {
        return Detected {
            encoding: UTF_8,
            confident: true,
            bom_len: 0,
        };
    }
    let mut detector = chardetng::EncodingDetector::new();
    detector.feed(bytes, true);
    let (encoding, confident) = detector.guess_assess(None, true);
    Detected {
        encoding,
        confident,
        bom_len: 0,
    }
}

/// Decode bytes and remove a matching byte-order mark.
pub fn decode(bytes: &[u8], enc: &'static Encoding) -> String {
    let bytes = match Encoding::for_bom(bytes) {
        Some((bom_enc, len)) if bom_enc == enc => &bytes[len..],
        _ => bytes,
    };
    enc.decode_without_bom_handling(bytes).0.into_owned()
}

/// Encode text without silently replacing unmappable characters.
pub fn encode(text: &str, enc: &'static Encoding, with_bom: bool) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    if enc == UTF_16LE || enc == UTF_16BE {
        if with_bom {
            out.extend_from_slice(if enc == UTF_16LE {
                &[0xff, 0xfe]
            } else {
                &[0xfe, 0xff]
            });
        }
        for unit in text.encode_utf16() {
            out.extend_from_slice(&if enc == UTF_16LE {
                unit.to_le_bytes()
            } else {
                unit.to_be_bytes()
            });
        }
    } else {
        let (bytes, _, errors) = enc.encode(text);
        if errors {
            return Err(format!(
                "Text contains characters not representable in {}; save as UTF-8 instead",
                enc.name()
            ));
        }
        if with_bom && enc == UTF_8 {
            out.extend_from_slice(&[0xef, 0xbb, 0xbf]);
        }
        out.extend_from_slice(&bytes);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utf8_sample_cut_mid_character() {
        let text = "ログ行です。".repeat(100);
        let bytes = text.as_bytes();
        let d = detect(&bytes[..bytes.len() - 1], false);
        assert_eq!(d.encoding, UTF_8);
        assert!(d.confident);
    }

    #[test]
    fn shift_jis_csv() {
        let sjis = by_label("shift_jis").unwrap();
        let bytes = encode("名前,値\r\n東京,大阪\r\n", sjis, false).unwrap();
        assert_eq!(detect(&bytes, false).encoding, sjis);
    }

    #[test]
    fn utf16le_with_bom() {
        let bytes = encode("hello world", UTF_16LE, true).unwrap();
        let found = detect(&bytes, false);
        assert_eq!((found.encoding, found.bom_len), (UTF_16LE, 2));
    }

    #[test]
    fn utf16le_without_bom() {
        let bytes = encode("hello world", UTF_16LE, false).unwrap();
        let found = detect(&bytes, false);
        assert_eq!((found.encoding, found.bom_len), (UTF_16LE, 0));
    }

    #[test]
    fn utf16be() {
        for bom in [true, false] {
            let bytes = encode("hello world", UTF_16BE, bom).unwrap();
            let found = detect(&bytes, false);
            assert_eq!(found.encoding, UTF_16BE);
            assert_eq!(found.bom_len, if bom { 2 } else { 0 });
        }
    }

    #[test]
    fn utf8_bom() {
        let found = detect(b"\xef\xbb\xbfhello", false);
        assert_eq!((found.encoding, found.bom_len), (UTF_8, 3));
        assert_eq!(decode(b"\xef\xbb\xbfhello", found.encoding), "hello");
    }

    #[test]
    fn html_meta_charset() {
        assert_eq!(
            detect(b"<meta charset=shift_jis>", true).encoding,
            by_label("shift_jis").unwrap()
        );
    }

    #[test]
    fn html_meta_http_equiv() {
        assert_eq!(
            detect(
                b"<meta http-equiv=\"Content-Type\" content=\"text/html; charset=Shift_JIS\">",
                true
            )
            .encoding,
            by_label("shift_jis").unwrap()
        );
    }

    #[test]
    fn shift_jis_roundtrip() {
        let sjis = by_label("shift_jis").unwrap();
        let text = "名前,値\r\n東京,大阪\r\n";
        assert_eq!(decode(&encode(text, sjis, false).unwrap(), sjis), text);
    }

    #[test]
    fn emoji_cannot_be_encoded_as_shift_jis() {
        assert!(encode("😀", by_label("shift_jis").unwrap(), false)
            .unwrap_err()
            .contains("UTF-8"));
    }

    #[test]
    fn utf16_roundtrip() {
        for enc in [UTF_16LE, UTF_16BE] {
            for bom in [true, false] {
                let text = "Hello 日本語 😀";
                assert_eq!(decode(&encode(text, enc, bom).unwrap(), enc), text);
            }
        }
    }
}

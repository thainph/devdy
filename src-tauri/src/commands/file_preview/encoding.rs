//! Text encoding detection and loss-aware conversion.
use encoding_rs::{Encoding, UTF_16BE, UTF_16LE, UTF_8};

pub struct Detected {
    pub encoding: &'static Encoding,
    pub confident: bool,
    pub bom_len: usize,
}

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
        let even = sample.chunks_exact(2).filter(|p| p[0] == 0).count();
        let odd = sample.chunks_exact(2).filter(|p| p[1] == 0).count();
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
    if std::str::from_utf8(bytes).is_ok() {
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

pub fn decode(bytes: &[u8], enc: &'static Encoding) -> String {
    let bytes = match Encoding::for_bom(bytes) {
        Some((bom_enc, len)) if bom_enc == enc => &bytes[len..],
        _ => bytes,
    };
    enc.decode_without_bom_handling(bytes).0.into_owned()
}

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
    fn detects_and_roundtrips_encodings() {
        let sjis = by_label("shift_jis").unwrap();
        let csv = "名前,値\r\n東京,大阪\r\n";
        let bytes = encode(csv, sjis, false).unwrap();
        assert_eq!(detect(&bytes, false).encoding, sjis);
        assert_eq!(decode(&bytes, sjis), csv);
        assert!(encode("😀", sjis, false).unwrap_err().contains("UTF-8"));
        for bom in [true, false] {
            let bytes = encode("hello world", UTF_16LE, bom).unwrap();
            let detected = detect(&bytes, false);
            assert_eq!(detected.encoding, UTF_16LE);
            assert_eq!(detected.bom_len, if bom { 2 } else { 0 });
            assert_eq!(decode(&bytes, detected.encoding), "hello world");
        }
        assert_eq!(detect(b"\xef\xbb\xbfhello", false).bom_len, 3);
        assert_eq!(detect(b"<meta charset=shift_jis>", true).encoding, sjis);
    }
}

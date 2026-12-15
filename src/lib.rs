//! basenc-family — base32/base64/basenc encode/decode.
//!
//! Faithful port of GNU coreutils 9.4 `src/basenc.c` plus the gnulib
//! `lib/base32.c` and `lib/base64.c` encode/decode-context engines.
//! One engine serves all three programs; `BaseKind` selects the
//! alphabet/codec exactly like the C `BASE_TYPE` compile-time switch.

use std::io::{self, Read, Write};
use std::os::unix::ffi::OsStrExt;

// ------------------------------------------------------------------
// diagnostics / quoting (same engine as SigmaOS-stty)
// ------------------------------------------------------------------

fn progname() -> Vec<u8> {
    std::env::args_os()
        .next()
        .map(|a| a.as_os_str().as_bytes().to_vec())
        .unwrap_or_else(|| b"basenc".to_vec())
}

fn progname_str() -> String {
    String::from_utf8_lossy(&progname()).into_owned()
}

fn err_str(e: i32) -> String {
    unsafe {
        let p = libc::strerror(e);
        if p.is_null() {
            return format!("Unknown error {e}");
        }
        std::ffi::CStr::from_ptr(p).to_string_lossy().into_owned()
    }
}

/// error(status, errno, fmt): "{prog}: {msg}" + optional ": {err}".
pub fn error_msg(msg: &str, err: Option<i32>) -> String {
    match err {
        Some(e) if e != 0 => format!("{}: {}: {}", progname_str(), msg, err_str(e)),
        _ => format!("{}: {}", progname_str(), msg),
    }
}

/// quotef: shell_escape (quote only when needed).
pub fn quotef(s: &[u8]) -> String {
    let needs = s.iter().any(|&b| {
        !(b.is_ascii_alphanumeric()
            || matches!(
                b,
                b'_' | b'-' | b'.' | b'/' | b':' | b'@' | b'%' | b'+' | b',' | b'='
            ))
    });
    if !needs && !s.is_empty() {
        return String::from_utf8_lossy(s).into_owned();
    }
    quoteaf(s)
}

// ------------------------------------------------------------------
// quotearg (locale / shell-escape styles) — same engine as siblings
// ------------------------------------------------------------------

fn utf8_locale() -> bool {
    use std::sync::OnceLock;
    static CACHE: OnceLock<bool> = OnceLock::new();
    *CACHE.get_or_init(|| unsafe {
        libc::setlocale(libc::LC_ALL, b"\0".as_ptr() as *const libc::c_char);
        let cs = libc::nl_langinfo(libc::CODESET);
        if cs.is_null() {
            return false;
        }
        let s = std::ffi::CStr::from_ptr(cs).to_string_lossy();
        s.eq_ignore_ascii_case("UTF-8") || s.eq_ignore_ascii_case("UTF8")
    })
}

fn utf8_decode(b: &[u8]) -> Option<(char, usize)> {
    let b0 = *b.first()?;
    if b0 < 0x80 {
        return Some((b0 as char, 1));
    }
    let (cp, len) = if b0 & 0xe0 == 0xc0 {
        (b0 as u32 & 0x1f, 2)
    } else if b0 & 0xf0 == 0xe0 {
        (b0 as u32 & 0x0f, 3)
    } else if b0 & 0xf8 == 0xf0 {
        (b0 as u32 & 0x07, 4)
    } else if b0 & 0xfc == 0xf8 {
        (b0 as u32 & 0x03, 5)
    } else if b0 & 0xfe == 0xfc {
        (b0 as u32 & 0x01, 6)
    } else {
        return None;
    };
    if b.len() < len {
        return None;
    }
    let mut cp = cp;
    for &x in &b[1..len] {
        if x & 0xc0 != 0x80 {
            return None;
        }
        cp = (cp << 6) | (x as u32 & 0x3f);
    }
    let min = match len {
        2 => 0x80,
        3 => 0x800,
        4 => 0x10000,
        5 => 0x200000,
        _ => 0x4000000,
    };
    if cp < min || cp > 0x7fffffff || (0xd800..=0xdfff).contains(&cp) {
        return None;
    }
    char::from_u32(cp).map(|c| (c, len))
}

/// locale_quoting_style via quote(): ‘x’ in UTF-8 locales, 'x' otherwise.
pub fn quote(s: &[u8]) -> String {
    let utf8 = utf8_locale();
    let (l, r) = if utf8 {
        ('\u{2018}', '\u{2019}')
    } else {
        ('\'', '\'')
    };
    let mut out = String::new();
    out.push(l);
    let mut i = 0usize;
    while i < s.len() {
        let b = s[i];
        match b {
            0x07 => out.push_str("\\a"),
            0x08 => out.push_str("\\b"),
            b'\t' => out.push_str("\\t"),
            b'\n' => out.push_str("\\n"),
            0x0b => out.push_str("\\v"),
            0x0c => out.push_str("\\f"),
            b'\r' => out.push_str("\\r"),
            b'\\' => out.push_str("\\\\"),
            0x20..=0x7e => out.push(b as char),
            _ => {
                if utf8 {
                    if let Some((ch, len)) = utf8_decode(&s[i..]) {
                        if len > 1 && !ch.is_control() {
                            out.push(ch);
                            i += len;
                            continue;
                        }
                    }
                }
                out.push_str(&format!("\\{:03o}", b));
            }
        }
        i += 1;
    }
    out.push(r);
    out
}

/// shell_escape_always_quoting_style via quoteaf().
pub fn quoteaf(s: &[u8]) -> String {
    let utf8 = utf8_locale();
    let printable = |b: u8| (0x20..=0x7e).contains(&b);
    let mut needs_ansi = false;
    let mut i = 0usize;
    while i < s.len() {
        let b = s[i];
        if printable(b) && b != b'\'' {
            i += 1;
            continue;
        }
        if utf8 && b >= 0x80 {
            if let Some((ch, len)) = utf8_decode(&s[i..]) {
                if len > 1 && !ch.is_control() {
                    i += len;
                    continue;
                }
            }
        }
        if b == b'\'' {
            i += 1;
            continue;
        }
        needs_ansi = true;
        break;
    }
    if !needs_ansi {
        let has_squote = s.contains(&b'\'');
        let has_dq_special = s
            .iter()
            .any(|&b| matches!(b, b'"' | b'$' | b'`' | b'\\' | b'!'));
        if has_squote && !has_dq_special {
            let mut out = String::from("\"");
            for &b in s {
                match b {
                    b'"' | b'$' | b'`' | b'\\' | b'!' => {
                        out.push('\\');
                        out.push(b as char);
                    }
                    _ => out.push(b as char),
                }
            }
            out.push('"');
            return out;
        }
        let mut out = String::from("'");
        for &b in s {
            if b == b'\'' {
                out.push_str("'\\''");
            } else {
                out.push(b as char);
            }
        }
        out.push('\'');
        return out;
    }
    let ansi_escape = |out: &mut String, b: u8| match b {
        0x07 => out.push_str("\\a"),
        0x08 => out.push_str("\\b"),
        b'\t' => out.push_str("\\t"),
        b'\n' => out.push_str("\\n"),
        0x0b => out.push_str("\\v"),
        0x0c => out.push_str("\\f"),
        b'\r' => out.push_str("\\r"),
        b'\\' => out.push_str("\\\\"),
        b'\'' => out.push_str("\\'"),
        _ => out.push_str(&format!("\\{:03o}", b)),
    };
    let mut out = String::new();
    let mut i = 0usize;
    while i < s.len() {
        let b = s[i];
        let simple = printable(b)
            || b == b'\''
            || (utf8
                && b >= 0x80
                && utf8_decode(&s[i..])
                    .map(|(ch, _)| !ch.is_control())
                    .unwrap_or(false));
        if simple {
            let mut j = i;
            while j < s.len() {
                let b2 = s[j];
                let ok = printable(b2)
                    || b2 == b'\''
                    || (utf8
                        && b2 >= 0x80
                        && utf8_decode(&s[j..])
                            .map(|(ch, len)| !ch.is_control() && len > 1)
                            .unwrap_or(false));
                if !ok {
                    break;
                }
                if b2 >= 0x80 {
                    if let Some((_, l)) = utf8_decode(&s[j..]) {
                        j += l;
                    } else {
                        j += 1;
                    }
                } else {
                    j += 1;
                }
            }
            if i == 0 {
                out.push('\'');
            }
            let start = i;
            i = j;
            out.push('\'');
            out.push_str(&String::from_utf8_lossy(&s[start..i]));
            out.push('\'');
            continue;
        }
        out.push_str("$'");
        ansi_escape(&mut out, b);
        i += 1;
        while i < s.len() {
            let b2 = s[i];
            let is_simple = printable(b2)
                || b2 == b'\''
                || (utf8
                    && b2 >= 0x80
                    && utf8_decode(&s[i..])
                        .map(|(ch, _)| !ch.is_control())
                        .unwrap_or(false));
            if is_simple {
                break;
            }
            ansi_escape(&mut out, b2);
            i += 1;
        }
    }
    out
}

// ------------------------------------------------------------------
// codecs — gnulib base64.c / base32.c + basenc.c extras
// ------------------------------------------------------------------

pub const ENC_BLOCKSIZE: usize = 1024 * 3 * 10; // 30720

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum BaseKind {
    Base64,
    Base64Url,
    Base32,
    Base32Hex,
    Base16,
    Base2Msbf,
    Base2Lsbf,
    Z85,
}

impl BaseKind {
    /// DEC_BLOCKSIZE per basenc.c selection.  `unified` selects the
    /// BASE_TYPE=42 (basenc) value 4200 for every codec; the standalone
    /// base64/base32 binaries use 1024*3 / 1024*5 respectively.
    pub fn dec_blocksize(self, unified: bool) -> usize {
        if unified {
            return 4200;
        }
        match self {
            BaseKind::Base64 | BaseKind::Base64Url => 1024 * 3,
            BaseKind::Base32 | BaseKind::Base32Hex => 1024 * 5,
            _ => 4200,
        }
    }

    /// BASE_LENGTH(len): encoded length for `len` input bytes.
    pub fn base_length(self, len: usize) -> usize {
        match self {
            BaseKind::Base64 | BaseKind::Base64Url => len.div_ceil(3) * 4,
            BaseKind::Base32 | BaseKind::Base32Hex => len.div_ceil(5) * 8,
            BaseKind::Base16 => len * 2,
            BaseKind::Base2Msbf | BaseKind::Base2Lsbf => len * 8,
            BaseKind::Z85 => len * 5 / 4,
        }
    }

    pub fn is_base(self, ch: u8) -> bool {
        match self {
            BaseKind::Base64 => isbase64(ch),
            BaseKind::Base64Url => isbase64url(ch),
            BaseKind::Base32 => isbase32(ch),
            BaseKind::Base32Hex => isbase32hex(ch),
            BaseKind::Base16 => isbase16(ch),
            BaseKind::Base2Msbf | BaseKind::Base2Lsbf => ch == b'0' || ch == b'1',
            BaseKind::Z85 => isz85(ch),
        }
    }
}

// ---- base64 ----

const B64C: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

fn b64val(c: u8) -> i32 {
    match c {
        b'A'..=b'Z' => (c - b'A') as i32,
        b'a'..=b'z' => (c - b'a' + 26) as i32,
        b'0'..=b'9' => (c - b'0' + 52) as i32,
        b'+' => 62,
        b'/' => 63,
        _ => -1,
    }
}

fn isbase64(ch: u8) -> bool {
    b64val(ch) >= 0
}

fn isbase64url(ch: u8) -> bool {
    ch == b'-' || ch == b'_' || (ch != b'+' && ch != b'/' && isbase64(ch))
}

/// base64_encode (gnulib): fast path for aligned blocks, slow path
/// handles '=' padding on the tail.
fn base64_encode(inp: &[u8], out: &mut [u8]) {
    let inlen0 = inp.len();
    let mut outlen = out.len();
    let mut ip = 0usize;
    let mut op = 0usize;
    if outlen % 4 == 0 && inlen0 == (outlen >> 2) * 3 {
        while ip < inlen0 {
            let i0 = inp[ip] as u32;
            let i1 = inp[ip + 1] as u32;
            let i2 = inp[ip + 2] as u32;
            out[op] = B64C[((i0 >> 2) & 0x3f) as usize];
            out[op + 1] = B64C[(((i0 << 4) + (i1 >> 4)) & 0x3f) as usize];
            out[op + 2] = B64C[(((i1 << 2) + (i2 >> 6)) & 0x3f) as usize];
            out[op + 3] = B64C[(i2 & 0x3f) as usize];
            op += 4;
            ip += 3;
        }
        return;
    }
    let mut inlen = inlen0 as i64;
    while inlen > 0 && outlen > 0 {
        out[op] = B64C[((inp[ip] as u32 >> 2) & 0x3f) as usize];
        op += 1;
        outlen -= 1;
        if outlen == 0 {
            break;
        }
        inlen -= 1;
        out[op] = B64C[((((inp[ip] as u32) << 4)
            + if inlen > 0 {
                inp[ip + 1] as u32 >> 4
            } else {
                0
            })
            & 0x3f) as usize];
        op += 1;
        outlen -= 1;
        if outlen == 0 {
            break;
        }
        out[op] = if inlen > 0 {
            inlen -= 1;
            let b2 = if inlen > 0 { inp[ip + 2] as u32 } else { 0 };
            B64C[((((inp[ip + 1] as u32) << 2) + (b2 >> 6)) & 0x3f) as usize]
        } else {
            b'='
        };
        op += 1;
        outlen -= 1;
        if outlen == 0 {
            break;
        }
        out[op] = if inlen > 0 {
            B64C[(inp[ip + 2] as u32 & 0x3f) as usize]
        } else {
            b'='
        };
        op += 1;
        outlen -= 1;
        if outlen == 0 {
            break;
        }
        if inlen > 0 {
            inlen -= 1;
        }
        if inlen > 0 {
            ip += 3;
        }
    }
}

fn base64url_encode(inp: &[u8], out: &mut [u8]) {
    base64_encode(inp, out);
    for b in out.iter_mut() {
        if *b == b'+' {
            *b = b'-';
        } else if *b == b'/' {
            *b = b'_';
        }
    }
}

// ---- base32 ----

const B32STR: &[u8; 32] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";

fn b32val(c: u8) -> i32 {
    match c {
        b'A'..=b'Z' => (c - b'A') as i32,
        b'2'..=b'7' => (c - b'2' + 26) as i32,
        _ => -1,
    }
}

fn isbase32(ch: u8) -> bool {
    b32val(ch) >= 0
}

fn isbase32hex(ch: u8) -> bool {
    ch.is_ascii_digit() || (b'A'..=b'V').contains(&ch)
}

/// base32_norm_to_hex table (indexed by char-0x32, covers '2'..'Z').
const BASE32_NORM_TO_HEX: [u8; 41] = [
    b'Q', b'R', b'S', b'T', b'U', b'V', // '2'..'7'
    0x38, 0x39, 0x3a, 0x3b, 0x3c, 0x3d, 0x3e, 0x3f, 0x40, // '8'..'@'
    b'0', b'1', b'2', b'3', b'4', b'5', b'6', b'7', // 'A'..'H'
    b'8', b'9', b'A', b'B', b'C', b'D', b'E', b'F', // 'I'..'P'
    b'G', b'H', b'I', b'J', b'K', b'L', b'M', b'N', // 'Q'..'X'
    b'O', b'P', // 'Y','Z'
];

fn base32_encode(inp: &[u8], out: &mut [u8]) {
    let mut inlen = inp.len() as i64;
    let mut outlen = out.len();
    let mut ip = 0usize;
    let mut op = 0usize;
    while inlen > 0 && outlen > 0 {
        out[op] = B32STR[((inp[ip] as u32 >> 3) & 0x1f) as usize];
        op += 1;
        outlen -= 1;
        if outlen == 0 {
            break;
        }
        inlen -= 1;
        out[op] = B32STR[((((inp[ip] as u32) << 2)
            + if inlen > 0 {
                inp[ip + 1] as u32 >> 6
            } else {
                0
            })
            & 0x1f) as usize];
        op += 1;
        outlen -= 1;
        if outlen == 0 {
            break;
        }
        out[op] = if inlen > 0 {
            B32STR[((inp[ip + 1] as u32 >> 1) & 0x1f) as usize]
        } else {
            b'='
        };
        op += 1;
        outlen -= 1;
        if outlen == 0 {
            break;
        }
        out[op] = if inlen > 0 {
            inlen -= 1;
            let b2 = if inlen > 0 { inp[ip + 2] as u32 } else { 0 };
            B32STR[((((inp[ip + 1] as u32) << 4) + (b2 >> 4)) & 0x1f) as usize]
        } else {
            b'='
        };
        op += 1;
        outlen -= 1;
        if outlen == 0 {
            break;
        }
        out[op] = if inlen > 0 {
            inlen -= 1;
            let b3 = if inlen > 0 { inp[ip + 3] as u32 } else { 0 };
            B32STR[((((inp[ip + 2] as u32) << 1) + (b3 >> 7)) & 0x1f) as usize]
        } else {
            b'='
        };
        op += 1;
        outlen -= 1;
        if outlen == 0 {
            break;
        }
        out[op] = if inlen > 0 {
            B32STR[((inp[ip + 3] as u32 >> 2) & 0x1f) as usize]
        } else {
            b'='
        };
        op += 1;
        outlen -= 1;
        if outlen == 0 {
            break;
        }
        out[op] = if inlen > 0 {
            inlen -= 1;
            let b4 = if inlen > 0 { inp[ip + 4] as u32 } else { 0 };
            B32STR[((((inp[ip + 3] as u32) << 3) + (b4 >> 5)) & 0x1f) as usize]
        } else {
            b'='
        };
        op += 1;
        outlen -= 1;
        if outlen == 0 {
            break;
        }
        out[op] = if inlen > 0 {
            B32STR[(inp[ip + 4] as u32 & 0x1f) as usize]
        } else {
            b'='
        };
        op += 1;
        outlen -= 1;
        if outlen == 0 {
            break;
        }
        if inlen > 0 {
            inlen -= 1;
        }
        if inlen > 0 {
            ip += 5;
        }
    }
}

fn base32hex_encode(inp: &[u8], out: &mut [u8]) {
    base32_encode(inp, out);
    for b in out.iter_mut() {
        debug_assert!((0x32..=0x5a).contains(b));
        *b = BASE32_NORM_TO_HEX[(*b - 0x32) as usize];
    }
}

// ---- base16 ----

const BASE16: &[u8; 16] = b"0123456789ABCDEF";

fn isbase16(ch: u8) -> bool {
    ch.is_ascii_digit() || (b'A'..=b'F').contains(&ch)
}

fn base16_encode(inp: &[u8], out: &mut [u8]) {
    for (i, &c) in inp.iter().enumerate() {
        out[i * 2] = BASE16[(c >> 4) as usize];
        out[i * 2 + 1] = BASE16[(c & 0x0f) as usize];
    }
}

// ---- z85 ----

const Z85_ENCODING: &[u8; 85] =
    b"0123456789abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ.-:+=^!/*?&<>()[]{}@%$#";

fn isz85(ch: u8) -> bool {
    // strchr(set, '\0') returns the terminator pointer, so NUL counts
    // as "in set" for the -i garbage filter (though the decoder rejects it).
    ch == 0 || ch.is_ascii_alphanumeric() || b".-:+=^!/*?&<>()[]{}@%$#".contains(&ch)
}

/// z85_decoding table indexed by c-33 for c in 33..=125.
const Z85_DECODING: [i8; 93] = [
    68, -1, 84, 83, 82, 72, -1, // ! " # $ % & '
    75, 76, 70, 65, -1, 63, 62, 69, // ( ) * + , - . /
    0, 1, 2, 3, 4, 5, 6, 7, 8, 9, // '0'..'9'
    64, -1, 73, 66, 74, 71, 81, // : ; < = > ? @
    36, 37, 38, 39, 40, 41, 42, 43, 44, 45, // 'A'..'J'
    46, 47, 48, 49, 50, 51, 52, 53, 54, 55, // 'K'..'T'
    56, 57, 58, 59, 60, 61, // 'U'..'Z'
    77, -1, 78, 67, -1, -1, // [ \ ] ^ _ `
    10, 11, 12, 13, 14, 15, 16, 17, 18, 19, // 'a'..'j'
    20, 21, 22, 23, 24, 25, 26, 27, 28, 29, // 'k'..'t'
    30, 31, 32, 33, 34, 35, // 'u'..'z'
    79, -1, 80, // { | }
];

// ------------------------------------------------------------------
// decoder state — mirrors struct base_decode_context
// ------------------------------------------------------------------

struct B64St {
    i: usize,
    buf: [u8; 4],
}

struct B32St {
    i: usize,
    buf: [u8; 8],
}

struct B16St {
    nibble: u8,
    have_nibble: bool,
}

struct Z85St {
    i: usize,
    octets: [u8; 5],
}

enum Inner {
    B64 {
        kind: BaseKind,
        st: B64St,
    },
    B32 {
        kind: BaseKind,
        st: B32St,
    },
    B16(B16St),
    /// base2 shares ctx->i as the bit counter (0..8)
    B2 {
        msbf: bool,
        octet: u8,
    },
    Z85(Z85St),
}

/// Mirrors C's `struct base_decode_context`: inner codec state plus
/// the outer `i` used by the EOF flush decision in do_decode.
pub struct Decoder {
    /// outer ctx.i
    i: usize,
    inner: Inner,
}

impl Decoder {
    pub fn new(kind: BaseKind) -> Self {
        let (i, inner) = match kind {
            BaseKind::Base64 | BaseKind::Base64Url => (
                0,
                Inner::B64 {
                    kind,
                    st: B64St { i: 0, buf: [0; 4] },
                },
            ),
            BaseKind::Base32 | BaseKind::Base32Hex => (
                0,
                Inner::B32 {
                    kind,
                    st: B32St { i: 0, buf: [0; 8] },
                },
            ),
            BaseKind::Base16 => (
                1,
                Inner::B16(B16St {
                    nibble: 0,
                    have_nibble: false,
                }),
            ),
            BaseKind::Base2Msbf | BaseKind::Base2Lsbf => (
                0,
                Inner::B2 {
                    msbf: kind == BaseKind::Base2Msbf,
                    octet: 0,
                },
            ),
            BaseKind::Z85 => (
                1,
                Inner::Z85(Z85St {
                    i: 0,
                    octets: [0; 5],
                }),
            ),
        };
        Decoder { i, inner }
    }

    /// baseXX_decode_ctx.  `input` may be empty (flush request).
    /// Returns (bytes_written, ok).
    pub fn decode_ctx(&mut self, input: &[u8], out: &mut [u8]) -> (usize, bool) {
        match &mut self.inner {
            Inner::B64 { kind, st } => {
                let (n, ok) = b64_decode_ctx(*kind, st, input, out);
                self.i = st.i;
                (n, ok)
            }
            Inner::B32 { kind, st } => {
                let (n, ok) = b32_decode_ctx(*kind, st, input, out);
                self.i = st.i;
                (n, ok)
            }
            Inner::B16(st) => b16_decode_ctx(st, input, out),
            Inner::B2 { msbf, octet } => {
                // outer self.i is the shared bit counter (ctx->i)
                let mut ipos = self.i;
                let (n, ok) = b2_decode(*msbf, octet, &mut ipos, input, out);
                self.i = ipos;
                (n, ok)
            }
            Inner::Z85(st) => {
                let (n, ok) = z85_decode_ctx(st, input, out);
                self.i = st.i;
                (n, ok)
            }
        }
    }
}

// ---- base64 decode context (gnulib get_4/decode_4) ----

fn get_4(st: &mut B64St, input: &[u8], pos: &mut usize, in_end: usize) -> ([u8; 4], usize) {
    if st.i == 4 {
        st.i = 0;
    }
    if st.i == 0 {
        let t = *pos;
        if in_end - t >= 4 && !input[t..t + 4].contains(&b'\n') {
            *pos += 4;
            return ([input[t], input[t + 1], input[t + 2], input[t + 3]], 4);
        }
    }
    let mut p = *pos;
    while p < in_end {
        let c = input[p];
        p += 1;
        if c != b'\n' {
            st.buf[st.i] = c;
            st.i += 1;
            if st.i == 4 {
                break;
            }
        }
    }
    *pos = p;
    (st.buf, st.i)
}

fn b64_val(kind: BaseKind, c: u8) -> u32 {
    match kind {
        BaseKind::Base64 => b64val(c) as u32,
        BaseKind::Base64Url => {
            if c == b'-' {
                62
            } else if c == b'_' {
                63
            } else {
                b64val(c) as u32
            }
        }
        _ => unreachable!(),
    }
}

/// decode_4: decode one 4-char group.  Mirrors the C out/outleft pair.
fn decode_4(
    input: &[u8],
    inlen: usize,
    kind: BaseKind,
    out: &mut [u8],
    opos: &mut usize,
    oleft: &mut usize,
) -> bool {
    if inlen < 2 {
        return false;
    }
    let isb = |c: u8| kind.is_base(c);
    if !isb(input[0]) || !isb(input[1]) {
        return false;
    }
    if *oleft > 0 {
        out[*opos] = ((b64_val(kind, input[0]) << 2) | (b64_val(kind, input[1]) >> 4)) as u8;
        *opos += 1;
        *oleft -= 1;
    }
    if inlen == 2 {
        return false;
    }
    if input[2] == b'=' {
        if inlen != 4 || input[3] != b'=' {
            return false;
        }
    } else {
        if !isb(input[2]) {
            return false;
        }
        if *oleft > 0 {
            out[*opos] =
                (((b64_val(kind, input[1]) << 4) & 0xf0) | (b64_val(kind, input[2]) >> 2)) as u8;
            *opos += 1;
            *oleft -= 1;
        }
        if inlen == 3 {
            return false;
        }
        if input[3] == b'=' {
            if inlen != 4 {
                return false;
            }
        } else {
            if !isb(input[3]) {
                return false;
            }
            if *oleft > 0 {
                out[*opos] =
                    (((b64_val(kind, input[2]) << 6) & 0xc0) | b64_val(kind, input[3])) as u8;
                *opos += 1;
                *oleft -= 1;
            }
        }
    }
    true
}

/// base64_decode_ctx / base64url_decode_ctx.
fn b64_decode_ctx(kind: BaseKind, st: &mut B64St, input: &[u8], out: &mut [u8]) -> (usize, bool) {
    // base64url_decode_ctx_wrapper rejects any '+' or '/' in the block
    // before decoding ("reject base64 input"), yielding zero output.
    if kind == BaseKind::Base64Url && input.iter().any(|&c| c == b'+' || c == b'/') {
        return (0, false);
    }
    let mut ip = 0usize;
    let mut inlen = input.len();
    let mut opos = 0usize;
    let mut oleft = out.len();
    let ctx_i = st.i;
    let flush_ctx = inlen == 0;
    loop {
        let mut outleft_save = oleft;
        if ctx_i == 0 && !flush_ctx {
            loop {
                outleft_save = oleft;
                if !decode_4(&input[ip..], inlen, kind, out, &mut opos, &mut oleft) {
                    break;
                }
                ip += 4;
                inlen -= 4;
            }
        }
        if inlen == 0 && !flush_ctx {
            break;
        }
        if inlen > 0 && input[ip] == b'\n' {
            ip += 1;
            inlen -= 1;
            continue;
        }
        opos -= outleft_save - oleft;
        oleft = outleft_save;
        let in_end = ip + inlen;
        let (non_nl, n_nl) = get_4(st, input, &mut ip, in_end);
        inlen = n_nl;
        if inlen == 0 || (inlen < 4 && !flush_ctx) {
            inlen = 0;
            break;
        }
        if !decode_4(&non_nl[..inlen], inlen, kind, out, &mut opos, &mut oleft) {
            break;
        }
        inlen = in_end - ip;
    }
    (opos, inlen == 0)
}

// ---- base32 decode context (gnulib get_8/decode_8) ----

fn get_8(st: &mut B32St, input: &[u8], pos: &mut usize, in_end: usize) -> ([u8; 8], usize) {
    if st.i == 8 {
        st.i = 0;
    }
    if st.i == 0 {
        let t = *pos;
        if in_end - t >= 8 && !input[t..t + 8].contains(&b'\n') {
            *pos += 8;
            return (
                [
                    input[t],
                    input[t + 1],
                    input[t + 2],
                    input[t + 3],
                    input[t + 4],
                    input[t + 5],
                    input[t + 6],
                    input[t + 7],
                ],
                8,
            );
        }
    }
    let mut p = *pos;
    while p < in_end {
        let c = input[p];
        p += 1;
        if c != b'\n' {
            st.buf[st.i] = c;
            st.i += 1;
            if st.i == 8 {
                break;
            }
        }
    }
    *pos = p;
    (st.buf, st.i)
}

/// Decode-side alphabet check for the base32 family.  For --base32hex the
/// C wrapper translates hex digits to the norm alphabet and leaves other
/// bytes untouched, so 'W'..'Z' pass through and decode as norm values.
fn b32_decode_isbase(kind: BaseKind, c: u8) -> bool {
    match kind {
        BaseKind::Base32 => isbase32(c),
        BaseKind::Base32Hex => isbase32hex(c) || matches!(c, b'W'..=b'Z'),
        _ => unreachable!(),
    }
}

fn b32_val(kind: BaseKind, c: u8) -> u32 {
    match kind {
        BaseKind::Base32 => b32val(c) as u32,
        BaseKind::Base32Hex => {
            if isbase32hex(c) {
                if c.is_ascii_digit() {
                    (c - b'0') as u32
                } else {
                    (c - b'A' + 10) as u32
                }
            } else {
                // 'W'..='Z' pass through the hex->norm translation unchanged
                b32val(c) as u32
            }
        }
        _ => unreachable!(),
    }
}

fn decode_8(
    input: &[u8],
    inlen: usize,
    kind: BaseKind,
    out: &mut [u8],
    opos: &mut usize,
    oleft: &mut usize,
) -> bool {
    if inlen < 8 {
        return false;
    }
    let isb = |c: u8| b32_decode_isbase(kind, c);
    if !isb(input[0]) || !isb(input[1]) {
        return false;
    }
    if *oleft > 0 {
        out[*opos] =
            (((b32_val(kind, input[0]) << 3) | (b32_val(kind, input[1]) >> 2)) & 0xff) as u8;
        *opos += 1;
        *oleft -= 1;
    }
    if input[2] == b'=' {
        if input[3] != b'='
            || input[4] != b'='
            || input[5] != b'='
            || input[6] != b'='
            || input[7] != b'='
        {
            return false;
        }
    } else {
        if !isb(input[2]) || !isb(input[3]) {
            return false;
        }
        if *oleft > 0 {
            out[*opos] = (((b32_val(kind, input[1]) << 6)
                | (b32_val(kind, input[2]) << 1)
                | (b32_val(kind, input[3]) >> 4))
                & 0xff) as u8;
            *opos += 1;
            *oleft -= 1;
        }
        if input[4] == b'=' {
            if input[5] != b'=' || input[6] != b'=' || input[7] != b'=' {
                return false;
            }
        } else {
            if !isb(input[4]) {
                return false;
            }
            if *oleft > 0 {
                out[*opos] = (((b32_val(kind, input[3]) << 4) | (b32_val(kind, input[4]) >> 1))
                    & 0xff) as u8;
                *opos += 1;
                *oleft -= 1;
            }
            if input[5] == b'=' {
                if input[6] != b'=' || input[7] != b'=' {
                    return false;
                }
            } else {
                if !isb(input[5]) || !isb(input[6]) {
                    return false;
                }
                if *oleft > 0 {
                    out[*opos] = (((b32_val(kind, input[4]) << 7)
                        | (b32_val(kind, input[5]) << 2)
                        | (b32_val(kind, input[6]) >> 3))
                        & 0xff) as u8;
                    *opos += 1;
                    *oleft -= 1;
                }
                if input[7] != b'=' {
                    if !isb(input[7]) {
                        return false;
                    }
                    if *oleft > 0 {
                        out[*opos] = (((b32_val(kind, input[6]) << 5) | b32_val(kind, input[7]))
                            & 0xff) as u8;
                        *opos += 1;
                        *oleft -= 1;
                    }
                }
            }
        }
    }
    true
}

fn b32_decode_ctx(kind: BaseKind, st: &mut B32St, input: &[u8], out: &mut [u8]) -> (usize, bool) {
    let mut ip = 0usize;
    let mut inlen = input.len();
    let mut opos = 0usize;
    let mut oleft = out.len();
    let ctx_i = st.i;
    let flush_ctx = inlen == 0;
    loop {
        let mut outleft_save = oleft;
        if ctx_i == 0 && !flush_ctx {
            loop {
                outleft_save = oleft;
                if !decode_8(&input[ip..], inlen, kind, out, &mut opos, &mut oleft) {
                    break;
                }
                ip += 8;
                inlen -= 8;
            }
        }
        if inlen == 0 && !flush_ctx {
            break;
        }
        if inlen > 0 && input[ip] == b'\n' {
            ip += 1;
            inlen -= 1;
            continue;
        }
        opos -= outleft_save - oleft;
        oleft = outleft_save;
        let in_end = ip + inlen;
        let (non_nl, n_nl) = get_8(st, input, &mut ip, in_end);
        inlen = n_nl;
        if inlen == 0 || (inlen < 8 && !flush_ctx) {
            inlen = 0;
            break;
        }
        if !decode_8(&non_nl[..inlen], inlen, kind, out, &mut opos, &mut oleft) {
            break;
        }
        inlen = in_end - ip;
    }
    (opos, inlen == 0)
}

// ---- base16 decode ----

fn b16_decode_ctx(st: &mut B16St, input: &[u8], out: &mut [u8]) -> (usize, bool) {
    let mut opos = 0usize;
    if input.is_empty() {
        return (0, !st.have_nibble);
    }
    for &c in input {
        if c == b'\n' {
            continue;
        }
        let nib = match c {
            b'0'..=b'9' => c - b'0',
            b'A'..=b'F' => c - b'A' + 10,
            _ => return (opos, false),
        };
        if st.have_nibble {
            if opos < out.len() {
                out[opos] = (st.nibble << 4) + nib;
                opos += 1;
            }
        } else {
            st.nibble = nib;
        }
        st.have_nibble = !st.have_nibble;
    }
    (opos, true)
}

// ---- base2 decode ----

fn b2_decode(
    msbf: bool,
    octet: &mut u8,
    ipos: &mut usize,
    input: &[u8],
    out: &mut [u8],
) -> (usize, bool) {
    let mut opos = 0usize;
    if input.is_empty() {
        return (0, *ipos == 0);
    }
    for &c in input {
        if c == b'\n' {
            continue;
        }
        if c != b'0' && c != b'1' {
            return (opos, false);
        }
        let bit = (c == b'1') as u8;
        if msbf {
            if *ipos == 0 {
                *ipos = 8;
            }
            *ipos -= 1;
            *octet |= bit << *ipos;
            if *ipos == 0 {
                out[opos] = *octet;
                *octet = 0;
                opos += 1;
            }
        } else {
            *octet |= bit << *ipos;
            *ipos += 1;
            if *ipos == 8 {
                out[opos] = *octet;
                *octet = 0;
                opos += 1;
                *ipos = 0;
            }
        }
    }
    (opos, true)
}

// ---- z85 decode ----

fn z85_decode_ctx(st: &mut Z85St, input: &[u8], out: &mut [u8]) -> (usize, bool) {
    let mut opos = 0usize;
    if input.is_empty() {
        return (0, st.i == 0);
    }
    for &c in input {
        if c == b'\n' {
            continue;
        }
        if !(33..=125).contains(&c) {
            return (opos, false);
        }
        let ch = Z85_DECODING[(c - 33) as usize];
        if ch < 0 {
            return (opos, false);
        }
        st.octets[st.i] = ch as u8;
        st.i += 1;
        if st.i == 5 {
            let lo = (st.octets[1] as u64) * 85 * 85 * 85
                + (st.octets[2] as u64) * 85 * 85
                + (st.octets[3] as u64) * 85
                + st.octets[4] as u64;
            let hi = (st.octets[0] as u64) * 85 * 85 * 85 * 85;
            let val = lo + hi;
            if (val >> 24) & !0xff != 0 {
                return (opos, false);
            }
            out[opos] = (val >> 24) as u8;
            out[opos + 1] = ((val >> 16) & 0xff) as u8;
            out[opos + 2] = ((val >> 8) & 0xff) as u8;
            out[opos + 3] = (val & 0xff) as u8;
            opos += 4;
            st.i = 0;
        }
    }
    (opos, true)
}

// ---- encoders ----

/// base_encode dispatch.  `out` must be BASE_LENGTH(in.len()) bytes.
/// Err(Z85BadLen) = z85 invalid input length.
#[derive(Debug)]
pub struct Z85BadLen;

pub fn base_encode(kind: BaseKind, inp: &[u8], out: &mut [u8]) -> Result<(), Z85BadLen> {
    match kind {
        BaseKind::Base64 => base64_encode(inp, out),
        BaseKind::Base64Url => base64url_encode(inp, out),
        BaseKind::Base32 => base32_encode(inp, out),
        BaseKind::Base32Hex => base32hex_encode(inp, out),
        BaseKind::Base16 => base16_encode(inp, out),
        BaseKind::Base2Msbf => base2_encode(inp, out, true),
        BaseKind::Base2Lsbf => base2_encode(inp, out, false),
        BaseKind::Z85 => z85_encode(inp, out)?,
    }
    Ok(())
}

fn base2_encode(inp: &[u8], out: &mut [u8], msbf: bool) {
    let mut op = 0usize;
    for &c0 in inp {
        let mut c = c0;
        for _ in 0..8 {
            out[op] = if msbf {
                if c & 0x80 != 0 {
                    b'1'
                } else {
                    b'0'
                }
            } else if c & 0x01 != 0 {
                b'1'
            } else {
                b'0'
            };
            if msbf {
                c <<= 1;
            } else {
                c >>= 1;
            }
            op += 1;
        }
    }
}

fn z85_encode(inp: &[u8], out: &mut [u8]) -> Result<(), Z85BadLen> {
    let mut ip = 0usize;
    let mut i = 0usize;
    let mut quad = [0u8; 4];
    let mut outidx = 0usize; // cumulative produced chars (C's outidx)
    loop {
        if ip >= inp.len() {
            if i == 0 {
                return Ok(());
            }
            return Err(Z85BadLen);
        }
        quad[i] = inp[ip];
        i += 1;
        ip += 1;
        if i == 4 {
            let val = ((quad[0] as u64) << 24)
                | ((quad[1] as u64) << 16)
                | ((quad[2] as u64) << 8)
                | quad[3] as u64;
            let mut v = val;
            let mut digits = [0u8; 5];
            for j in (0..5).rev() {
                digits[j] = Z85_ENCODING[(v % 85) as usize];
                v /= 85;
            }
            for j in 0..5 {
                if outidx + j < out.len() {
                    out[outidx + j] = digits[j];
                }
            }
            outidx += 5;
            i = 0;
        }
    }
}

// ------------------------------------------------------------------
// drivers — wrap_write / do_encode / do_decode
// ------------------------------------------------------------------

/// Failure carrying the exact GNU diagnostic (stderr text, exit code).
#[derive(Debug)]
pub struct Fail {
    pub msg: String,
    pub code: i32,
}

impl Fail {
    fn msg_only(msg: String) -> Self {
        Fail { msg, code: 1 }
    }
    /// usage(EXIT_FAILURE): message already printed style + Try line.
    fn usage(msg: String) -> Self {
        let p = progname_str();
        Fail {
            msg: format!(
                "{}\nTry '{} --help' for more information.",
                error_msg(&msg, None),
                p
            ),
            code: 1,
        }
    }
}

fn write_error_msg(e: &io::Error) -> Fail {
    let errno = e.raw_os_error().unwrap_or(0);
    Fail::msg_only(error_msg("write error", Some(errno)))
}

fn read_error_msg(e: &io::Error) -> Fail {
    let errno = e.raw_os_error().unwrap_or(0);
    Fail::msg_only(error_msg("read error", Some(errno)))
}

/// wrap_write: emit `buf` wrapped at `wrap` columns (0 = no wrap).
fn wrap_write(buf: &[u8], wrap: usize, col: &mut usize, out: &mut dyn Write) -> Result<(), Fail> {
    if wrap == 0 {
        out.write_all(buf).map_err(|e| write_error_msg(&e))?;
        return Ok(());
    }
    let mut written = 0usize;
    while written < buf.len() {
        let to_write = std::cmp::min(wrap - *col, buf.len() - written);
        if to_write == 0 {
            out.write_all(b"\n").map_err(|e| write_error_msg(&e))?;
            *col = 0;
        } else {
            out.write_all(&buf[written..written + to_write])
                .map_err(|e| write_error_msg(&e))?;
            *col += to_write;
            written += to_write;
        }
    }
    Ok(())
}

/// do_encode: stream input through ENC_BLOCKSIZE chunks.
pub fn do_encode(
    kind: BaseKind,
    mut input: impl Read,
    out: &mut dyn Write,
    wrap_column: usize,
) -> Result<(), Fail> {
    let mut current_column = 0usize;
    let mut inbuf = vec![0u8; ENC_BLOCKSIZE];
    let mut outbuf = vec![0u8; kind.base_length(ENC_BLOCKSIZE)];
    loop {
        let mut sum = 0usize;
        loop {
            let want = ENC_BLOCKSIZE - sum;
            match read_full(&mut input, &mut inbuf[sum..sum + want]) {
                Ok((n, hit_eof)) => {
                    sum += n;
                    if hit_eof || sum >= ENC_BLOCKSIZE {
                        break;
                    }
                }
                Err(e) => return Err(read_error_msg(&e)),
            }
        }
        if sum > 0 {
            let olen = kind.base_length(sum);
            base_encode(kind, &inbuf[..sum], &mut outbuf[..olen]).map_err(|_| {
                Fail::msg_only(error_msg(
                    "invalid input (length must be multiple of 4 characters)",
                    None,
                ))
            })?;
            wrap_write(&outbuf[..olen], wrap_column, &mut current_column, out)?;
        }
        if sum < ENC_BLOCKSIZE {
            break;
        }
    }
    if wrap_column != 0 && current_column > 0 {
        out.write_all(b"\n").map_err(|e| write_error_msg(&e))?;
    }
    Ok(())
}

/// do_decode.
pub fn do_decode(
    kind: BaseKind,
    unified_blocks: bool,
    mut input: impl Read,
    out: &mut dyn Write,
    ignore_garbage: bool,
) -> Result<(), Fail> {
    let dec = kind.dec_blocksize(unified_blocks);
    let enc_per_block = kind.base_length(dec);
    let mut inbuf = vec![0u8; enc_per_block];
    let mut outbuf = vec![0u8; dec];
    let mut ctx = Decoder::new(kind);
    let mut eof = false;
    loop {
        let mut sum = 0usize;
        while sum < enc_per_block && !eof {
            let want = enc_per_block - sum;
            let mut tmp = vec![0u8; want];
            match read_full(&mut input, &mut tmp) {
                Ok((n, hit_eof)) => {
                    let mut n = n;
                    if ignore_garbage {
                        let mut i = 0usize;
                        while i < n {
                            let c = tmp[i];
                            if kind.is_base(c) || c == b'=' {
                                i += 1;
                            } else {
                                tmp.copy_within(i + 1..n, i);
                                n -= 1;
                            }
                        }
                    }
                    inbuf[sum..sum + n].copy_from_slice(&tmp[..n]);
                    sum += n;
                    if hit_eof {
                        eof = true;
                    }
                }
                Err(e) => return Err(read_error_msg(&e)),
            }
        }
        for k in 0..(1 + usize::from(eof)) {
            if k == 1 && ctx.i == 0 {
                break;
            }
            let (written, ok) =
                ctx.decode_ctx(if k == 0 { &inbuf[..sum] } else { &[] }, &mut outbuf);
            out.write_all(&outbuf[..written])
                .map_err(|e| write_error_msg(&e))?;
            if !ok {
                return Err(Fail::msg_only(error_msg("invalid input", None)));
            }
        }
        if eof {
            break;
        }
    }
    Ok(())
}

/// fread semantics: fill as much as possible until EOF or error.
/// Returns (bytes_read, hit_eof).
fn read_full(input: &mut impl Read, buf: &mut [u8]) -> io::Result<(usize, bool)> {
    let mut total = 0usize;
    while total < buf.len() {
        match input.read(&mut buf[total..]) {
            Ok(0) => return Ok((total, true)),
            Ok(n) => total += n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        }
    }
    Ok((total, false))
}

// ------------------------------------------------------------------
// xstrtoimax (gnulib xstrtol, base 10, no suffixes) for -w/--wrap
// ------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum StrtolErr {
    Ok,
    Overflow,             // LONGINT_OVERFLOW
    InvalidSuffixChar,    // LONGINT_INVALID_SUFFIX_CHAR
    InvalidSuffixCharOvf, // LONGINT_INVALID_SUFFIX_CHAR_WITH_OVERFLOW
    Invalid,              // LONGINT_INVALID
}

fn xstrtoimax(s: &[u8]) -> (StrtolErr, i64) {
    // strtoimax: skip leading isspace (C locale), optional sign, digits.
    let mut i = 0usize;
    while i < s.len() && matches!(s[i], b' ' | b'\t' | b'\n' | 0x0b | 0x0c | b'\r') {
        i += 1;
    }
    let mut neg = false;
    if i < s.len() && (s[i] == b'+' || s[i] == b'-') {
        neg = s[i] == b'-';
        i += 1;
    }
    let start = i;
    let mut val: u64 = 0;
    let mut overflow = false;
    while i < s.len() && s[i].is_ascii_digit() {
        let d = (s[i] - b'0') as u64;
        if val > (u64::MAX - d) / 10 {
            overflow = true;
        } else if !overflow {
            val = val * 10 + d;
        }
        i += 1;
    }
    if i == start {
        // no digits consumed
        return (StrtolErr::Invalid, 0);
    }
    // trailing characters: with suffixes="" any leftover is invalid
    let err = if i < s.len() {
        if overflow {
            StrtolErr::InvalidSuffixCharOvf
        } else {
            StrtolErr::InvalidSuffixChar
        }
    } else if overflow {
        StrtolErr::Overflow
    } else {
        StrtolErr::Ok
    };
    let v = if neg {
        if overflow || val > i64::MAX as u64 {
            i64::MIN
        } else {
            -(val as i64)
        }
    } else if overflow || val > i64::MAX as u64 {
        i64::MAX
    } else {
        val as i64
    };
    (err, v)
}

// ------------------------------------------------------------------
// getopt_long("diw:") emulation — permutation enabled
// ------------------------------------------------------------------

#[derive(Clone, Debug)]
enum Opt {
    Decode,
    Wrap(Vec<u8>),
    IgnoreGarbage,
    /// basenc encoding selectors
    Base64,
    Base64Url,
    Base32,
    Base32Hex,
    Base16,
    Base2Msbf,
    Base2Lsbf,
    Z85,
    Help,
    Version,
}

struct LongOpt {
    name: &'static str,
    has_arg: bool,
    make: fn(Option<Vec<u8>>) -> Opt,
}

const LONG_BASE: &[LongOpt] = &[
    LongOpt {
        name: "decode",
        has_arg: false,
        make: |_| Opt::Decode,
    },
    LongOpt {
        name: "wrap",
        has_arg: true,
        make: |a| Opt::Wrap(a.unwrap_or_default()),
    },
    LongOpt {
        name: "ignore-garbage",
        has_arg: false,
        make: |_| Opt::IgnoreGarbage,
    },
    LongOpt {
        name: "help",
        has_arg: false,
        make: |_| Opt::Help,
    },
    LongOpt {
        name: "version",
        has_arg: false,
        make: |_| Opt::Version,
    },
];

const LONG_BASENC_EXTRA: &[LongOpt] = &[
    LongOpt {
        name: "base64",
        has_arg: false,
        make: |_| Opt::Base64,
    },
    LongOpt {
        name: "base64url",
        has_arg: false,
        make: |_| Opt::Base64Url,
    },
    LongOpt {
        name: "base32",
        has_arg: false,
        make: |_| Opt::Base32,
    },
    LongOpt {
        name: "base32hex",
        has_arg: false,
        make: |_| Opt::Base32Hex,
    },
    LongOpt {
        name: "base16",
        has_arg: false,
        make: |_| Opt::Base16,
    },
    LongOpt {
        name: "base2msbf",
        has_arg: false,
        make: |_| Opt::Base2Msbf,
    },
    LongOpt {
        name: "base2lsbf",
        has_arg: false,
        make: |_| Opt::Base2Lsbf,
    },
    LongOpt {
        name: "z85",
        has_arg: false,
        make: |_| Opt::Z85,
    },
];

fn long_table(basenc: bool) -> Vec<&'static LongOpt> {
    let mut v: Vec<&'static LongOpt> = Vec::new();
    if basenc {
        // C table order: decode, wrap, ignore-garbage, base*, help, version
        for lo in LONG_BASE.iter().take(3) {
            v.push(lo);
        }
        for lo in LONG_BASENC_EXTRA {
            v.push(lo);
        }
        for lo in LONG_BASE.iter().skip(3) {
            v.push(lo);
        }
    } else {
        for lo in LONG_BASE {
            v.push(lo);
        }
    }
    v
}

/// Parse argv with getopt_long semantics (permute).  Returns
/// (opts_in_order, operands, first_error).  Scanning stops at the first
/// getopt error, like glibc — events before it are preserved so the
/// caller can honor --help/--version precedence.
fn parse_opts(args: &[Vec<u8>], basenc: bool) -> (Vec<Opt>, Vec<Vec<u8>>, Option<Fail>) {
    let table = long_table(basenc);
    let mut opts = Vec::new();
    let mut operands: Vec<Vec<u8>> = Vec::new();
    let mut err: Option<Fail> = None;
    let mut i = 0usize;
    let mut options_done = false;
    'outer: while i < args.len() {
        let e = &args[i];
        if options_done || e.len() < 2 || e[0] != b'-' {
            operands.push(e.clone());
            i += 1;
            continue;
        }
        if e == b"--" {
            options_done = true;
            i += 1;
            continue;
        }
        if e[1] == b'-' {
            let body = &e[2..];
            let eq = body.iter().position(|&b| b == b'=');
            let (name, inline) = match eq {
                Some(p) => (&body[..p], Some(body[p + 1..].to_vec())),
                None => (body, None),
            };
            let mut found: Option<&LongOpt> =
                table.iter().find(|lo| lo.name.as_bytes() == name).copied();
            if found.is_none() && !name.is_empty() {
                let matches: Vec<&&LongOpt> = table
                    .iter()
                    .filter(|lo| lo.name.as_bytes().starts_with(name))
                    .collect();
                if matches.len() == 1 {
                    found = Some(*matches[0]);
                } else if matches.len() > 1 {
                    let list: Vec<String> = matches
                        .iter()
                        .map(|lo| format!("'--{}'", lo.name))
                        .collect();
                    err = Some(Fail::usage(format!(
                        "option '--{}' is ambiguous; possibilities: {}",
                        String::from_utf8_lossy(name),
                        list.join(" ")
                    )));
                    break 'outer;
                }
            }
            let Some(lo) = found else {
                err = Some(Fail::usage(format!(
                    "unrecognized option '{}'",
                    String::from_utf8_lossy(e)
                )));
                break 'outer;
            };
            let arg: Option<Vec<u8>> = if lo.has_arg {
                match inline {
                    Some(v) => Some(v),
                    None => {
                        if i + 1 < args.len() {
                            i += 1;
                            Some(args[i].clone())
                        } else {
                            err = Some(Fail::usage(format!(
                                "option '--{}' requires an argument",
                                lo.name
                            )));
                            break 'outer;
                        }
                    }
                }
            } else {
                if inline.is_some() {
                    err = Some(Fail::usage(format!(
                        "option '--{}' doesn't allow an argument",
                        lo.name
                    )));
                    break 'outer;
                }
                None
            };
            opts.push((lo.make)(arg));
            i += 1;
        } else {
            let e = e.clone();
            let mut j = 1usize;
            while j < e.len() {
                let c = e[j];
                j += 1;
                match c {
                    b'd' => opts.push(Opt::Decode),
                    b'i' => opts.push(Opt::IgnoreGarbage),
                    b'w' => {
                        let arg: Vec<u8> = if j < e.len() {
                            e[j..].to_vec()
                        } else if i + 1 < args.len() {
                            i += 1;
                            args[i].clone()
                        } else {
                            err = Some(Fail::usage(
                                "option requires an argument -- 'w'".to_string(),
                            ));
                            break 'outer;
                        };
                        opts.push(Opt::Wrap(arg));
                        break;
                    }
                    _ => {
                        err = Some(Fail::usage(format!("invalid option -- '{}'", c as char)));
                        break 'outer;
                    }
                }
            }
            i += 1;
        }
    }
    (opts, operands, err)
}

// ------------------------------------------------------------------
// help / version / run
// ------------------------------------------------------------------

fn help_text(basenc: bool, tool: &str) -> String {
    let prog = progname_str();
    let bt = if tool == "base32" { 32 } else { 64 };
    let mut s = String::new();
    s.push_str(&format!("Usage: {prog} [OPTION]... [FILE]\n"));
    if basenc {
        s.push_str("basenc encode or decode FILE, or standard input, to standard output.\n\n");
    } else {
        s.push_str(&format!(
            "Base{bt} encode or decode FILE, or standard input, to standard output.\n\n"
        ));
    }
    s.push_str("With no FILE, or when FILE is -, read standard input.\n\n");
    s.push_str("Mandatory arguments to long options are mandatory for short options too.\n");
    if basenc {
        s.push_str("      --base64          same as 'base64' program (RFC4648 section 4)\n");
        s.push_str("      --base64url       file- and url-safe base64 (RFC4648 section 5)\n");
        s.push_str("      --base32          same as 'base32' program (RFC4648 section 6)\n");
        s.push_str("      --base32hex       extended hex alphabet base32 (RFC4648 section 7)\n");
        s.push_str("      --base16          hex encoding (RFC4648 section 8)\n");
        s.push_str("      --base2msbf       bit string with most significant bit (msb) first\n");
        s.push_str("      --base2lsbf       bit string with least significant bit (lsb) first\n");
    }
    s.push_str("  -d, --decode          decode data\n");
    s.push_str("  -i, --ignore-garbage  when decoding, ignore non-alphabet characters\n");
    s.push_str("  -w, --wrap=COLS       wrap encoded lines after COLS character (default 76).\n");
    s.push_str("                          Use 0 to disable line wrapping\n");
    if basenc {
        s.push_str("      --z85             ascii85-like encoding (ZeroMQ spec:32/Z85);\n");
        s.push_str(
            "                        when encoding, input length must be a multiple of 4;\n",
        );
        s.push_str("                        when decoding, input length must be a multiple of 5\n");
    }
    s.push_str("      --help        display this help and exit\n");
    s.push_str("      --version     output version information and exit\n\n");
    if basenc {
        s.push_str("When decoding, the input may contain newlines in addition to the bytes of\n");
        s.push_str("the formal alphabet.  Use --ignore-garbage to attempt to recover\n");
        s.push_str("from any other non-alphabet bytes in the encoded stream.\n\n");
    } else {
        let name = tool;
        s.push_str(&format!(
            "The data are encoded as described for the {name} alphabet in RFC 4648.\nWhen decoding, the input may contain newlines in addition to the bytes of\nthe formal {name} alphabet.  Use --ignore-garbage to attempt to recover\nfrom any other non-alphabet bytes in the encoded stream.\n\n"
        ));
    }
    s.push_str("GNU coreutils online help: <https://www.gnu.org/software/coreutils/>\n");
    s.push_str(&format!(
        "Full documentation <https://www.gnu.org/software/coreutils/{tool}>\n"
    ));
    s.push_str(&format!(
        "or available locally via: info '(coreutils) {tool} invocation'\n"
    ));
    s
}

fn version_text(tool: &str) -> String {
    let mut s = format!("{tool} (SigmaOS) 0.1.0\n");
    s.push_str("Copyright (C) 2026 SigmaOS Contributors\n");
    s.push_str("License GPLv3+: GNU GPL version 3 or later <https://gnu.org/licenses/gpl.html>.\n");
    s.push_str("This is free software: you are free to change and redistribute it.\n");
    s.push_str("There is NO WARRANTY, to the extent permitted by law.\n\n");
    if tool == "basenc" {
        s.push_str("Written by Simon Josefsson and Assaf Gordon.\n");
    } else {
        s.push_str("Written by Simon Josefsson.\n");
    }
    s
}

fn opt_to_kind(o: &Opt) -> Option<BaseKind> {
    match o {
        Opt::Base64 => Some(BaseKind::Base64),
        Opt::Base64Url => Some(BaseKind::Base64Url),
        Opt::Base32 => Some(BaseKind::Base32),
        Opt::Base32Hex => Some(BaseKind::Base32Hex),
        Opt::Base16 => Some(BaseKind::Base16),
        Opt::Base2Msbf => Some(BaseKind::Base2Msbf),
        Opt::Base2Lsbf => Some(BaseKind::Base2Lsbf),
        Opt::Z85 => Some(BaseKind::Z85),
        _ => None,
    }
}

/// Run the tool.  `default_kind` selects the codec for base32/base64;
/// `basenc` enables the encoding-selector long options (required).
pub fn run(default_kind: BaseKind, basenc: bool, tool: &str) -> i32 {
    let args_os: Vec<std::ffi::OsString> = std::env::args_os().skip(1).collect();
    let args: Vec<Vec<u8>> = args_os
        .iter()
        .map(|a| a.as_os_str().as_bytes().to_vec())
        .collect();

    let (opts, operands, perr) = parse_opts(&args, basenc);

    // Replay option events in order: help/version/-w validation happen
    // at their position, before any later getopt error.
    let mut decode = false;
    let mut ignore_garbage = false;
    let mut wrap_column: usize = 76;
    let mut kind = default_kind;
    let mut kind_seen = !basenc;
    for o in &opts {
        match o {
            Opt::Help => {
                print!("{}", help_text(basenc, tool));
                return 0;
            }
            Opt::Version => {
                print!("{}", version_text(tool));
                return 0;
            }
            Opt::Decode => decode = true,
            Opt::IgnoreGarbage => ignore_garbage = true,
            Opt::Wrap(arg) => {
                let (s_err, w) = xstrtoimax(arg);
                // LONGINT_OVERFLOW(1) < s_err → suffix/invalid errors
                let bad = matches!(
                    s_err,
                    StrtolErr::InvalidSuffixChar
                        | StrtolErr::InvalidSuffixCharOvf
                        | StrtolErr::Invalid
                ) || w < 0;
                if bad {
                    eprintln!(
                        "{}",
                        error_msg(&format!("invalid wrap size: {}", quote(arg)), None)
                    );
                    return 1;
                }
                // s_err==LONGINT_OVERFLOW or w>IDX_MAX → 0; else w
                wrap_column = if s_err == StrtolErr::Overflow {
                    0
                } else {
                    w as usize
                };
            }
            _ => {
                if let Some(k) = opt_to_kind(o) {
                    kind = k;
                    kind_seen = true;
                }
            }
        }
    }
    if let Some(f) = perr {
        eprintln!("{}", f.msg);
        return f.code;
    }
    if !kind_seen {
        eprintln!("{}", Fail::usage("missing encoding type".to_string()).msg);
        return 1;
    }
    if operands.len() > 1 {
        eprintln!(
            "{}",
            Fail::usage(format!("extra operand {}", quote(&operands[1]))).msg
        );
        return 1;
    }

    // open input
    let infile: &[u8] = operands.first().map(|v| v.as_slice()).unwrap_or(b"-");
    let mut input: Box<dyn Read> = if infile == b"-" {
        Box::new(io::stdin())
    } else {
        match std::fs::File::open(std::ffi::OsStr::from_bytes(infile)) {
            Ok(f) => Box::new(f),
            Err(e) => {
                let errno = e.raw_os_error().unwrap_or(0);
                eprintln!("{}", error_msg(&quotef(infile), Some(errno)));
                return 1;
            }
        }
    };

    let stdout = io::stdout();
    let mut out = io::BufWriter::new(stdout.lock());
    let res = if decode {
        do_decode(kind, basenc, &mut input, &mut out, ignore_garbage)
    } else {
        do_encode(kind, &mut input, &mut out, wrap_column)
    };
    // close_stdout: flush + report write errors
    if let Err(e) = out.flush() {
        eprintln!("{}", write_error_msg(&e).msg);
        return 1;
    }
    match res {
        Ok(()) => 0,
        Err(f) => {
            eprintln!("{}", f.msg);
            f.code
        }
    }
}

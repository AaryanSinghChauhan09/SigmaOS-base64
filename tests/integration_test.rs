//! Integration tests for the basenc-family codec engine.
//!
//! Vectors verified byte-identical against GNU coreutils 9.4
//! `basenc`/`base64`/`base32`.

use sigmaos_base64::{base_encode, do_decode, do_encode, BaseKind, Decoder};
use std::io::Cursor;

fn enc(kind: BaseKind, data: &[u8]) -> Vec<u8> {
    let mut out = vec![0u8; kind.base_length(data.len()) + 8];
    base_encode(kind, data, &mut out).unwrap();
    // trim padding-free tail: encoders write exactly base_length bytes
    out.truncate(kind.base_length(data.len()));
    out
}

fn dec(kind: BaseKind, data: &[u8]) -> (Vec<u8>, bool) {
    let mut out = vec![0u8; data.len() * 2 + 64];
    let mut ctx = Decoder::new(kind);
    let (n, ok) = ctx.decode_ctx(data, &mut out);
    // flush
    let (n2, ok2) = ctx.decode_ctx(&[], &mut out[n..]);
    out.truncate(n + n2);
    (out, ok && ok2)
}

#[test]
fn rfc4648_vectors_base64() {
    let cases: &[(&[u8], &str)] = &[
        (b"", ""),
        (b"f", "Zg=="),
        (b"fo", "Zm8="),
        (b"foo", "Zm9v"),
        (b"foob", "Zm9vYg=="),
        (b"fooba", "Zm9vYmE="),
        (b"foobar", "Zm9vYmFy"),
    ];
    for (raw, b64) in cases {
        assert_eq!(enc(BaseKind::Base64, raw), b64.as_bytes(), "encode {raw:?}");
        let (back, ok) = dec(BaseKind::Base64, b64.as_bytes());
        assert!(ok);
        assert_eq!(back, *raw, "decode {b64}");
    }
}

#[test]
fn rfc4648_vectors_base32() {
    let cases: &[(&[u8], &str)] = &[
        (b"", ""),
        (b"f", "MY======"),
        (b"fo", "MZXQ===="),
        (b"foo", "MZXW6==="),
        (b"foob", "MZXW6YQ="),
        (b"fooba", "MZXW6YTB"),
        (b"foobar", "MZXW6YTBOI======"),
    ];
    for (raw, b32) in cases {
        assert_eq!(enc(BaseKind::Base32, raw), b32.as_bytes(), "encode {raw:?}");
        let (back, ok) = dec(BaseKind::Base32, b32.as_bytes());
        assert!(ok);
        assert_eq!(back, *raw, "decode {b32}");
    }
}

#[test]
fn base64url_uses_dash_underscore() {
    // 0xfb 0xff 0xfe -> -_-_ in url alphabet vs +//+ in standard
    let data = [0xfb, 0xff, 0xfe];
    assert_eq!(enc(BaseKind::Base64, &data), b"+//+");
    assert_eq!(enc(BaseKind::Base64Url, &data), b"-__-");
    let (back, ok) = dec(BaseKind::Base64Url, b"-__-");
    assert!(ok);
    assert_eq!(back, data);
}

#[test]
fn base16_is_plain_hex() {
    assert_eq!(enc(BaseKind::Base16, b"hello"), b"68656C6C6F");
    let (back, ok) = dec(BaseKind::Base16, b"68656C6C6F\n");
    assert!(ok);
    assert_eq!(back, b"hello");
}

#[test]
fn base2_bit_orders() {
    // 'A' = 01000001
    assert_eq!(enc(BaseKind::Base2Msbf, b"A"), b"01000001");
    assert_eq!(enc(BaseKind::Base2Lsbf, b"A"), b"10000010");
    let (back, ok) = dec(BaseKind::Base2Msbf, b"01000001");
    assert!(ok);
    assert_eq!(back, b"A");
}

#[test]
fn z85_roundtrip() {
    let data = b"hello!"; // 6 bytes -> not multiple of 4; z85 needs multiples
                          // GNU z85 requires input length multiple of 4
    let mut out = vec![0u8; 64];
    assert!(base_encode(BaseKind::Z85, data, &mut out).is_err());
    let data4 = b"hell";
    let mut out = vec![0u8; 16];
    assert!(base_encode(BaseKind::Z85, data4, &mut out).is_ok());
    assert_eq!(&out[..5], b"xK#0@");
}

#[test]
fn decode_partial_group_emits_floor_bytes() {
    // GNU decodes the floor bits of a truncated final group, then
    // reports "invalid input" (ok=false) but keeps the bytes.
    let (out, ok) = dec(BaseKind::Base64, b"QQ");
    assert!(!ok);
    assert_eq!(out, b"A");
    // 'aGVs' -> "hel", then 'bG8' (3 chars) -> "lo" before failing
    let (out, ok) = dec(BaseKind::Base64, b"aGVsbG8");
    assert!(!ok);
    assert_eq!(out, b"hello");
}

#[test]
fn decode_ignores_newlines() {
    let (out, ok) = dec(BaseKind::Base64, b"aGVs\nbG8=\n");
    assert!(ok);
    assert_eq!(out, b"hello");
}

#[test]
fn base32hex_wxyz_pass_through() {
    // GNU's hex->norm translation leaves W..Z untouched, and the norm
    // decoder accepts them (values 22..25).
    let (out, ok) = dec(BaseKind::Base32Hex, b"WXYZ====");
    assert!(ok);
    assert_eq!(out, [0xb5, 0xf1]);
}

#[test]
fn do_encode_wrap_columns() {
    let input = Cursor::new(b"hello world".to_vec());
    let mut out = Vec::new();
    do_encode(BaseKind::Base64, input, &mut out, 4).unwrap();
    // "aGVsbG8gd29ybGQ=" wrapped at 4 -> "aGVs\nbG8g\nd29y\nbGQ=\n"
    assert_eq!(out, b"aGVs\nbG8g\nd29y\nbGQ=\n");
}

#[test]
fn do_decode_stream_roundtrip() {
    let raw: Vec<u8> = (0u8..=255).cycle().take(100_000).collect();
    let mut enc_out = Vec::new();
    do_encode(BaseKind::Base64, Cursor::new(&raw), &mut enc_out, 0).unwrap();
    let mut dec_out = Vec::new();
    do_decode(
        BaseKind::Base64,
        true,
        Cursor::new(&enc_out),
        &mut dec_out,
        false,
    )
    .unwrap();
    assert_eq!(dec_out, raw);
}

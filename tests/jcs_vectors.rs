const VECTORS: &[(&[u8], &[u8])] = &[
    // 1. Object keys are sorted.
    (br#"{"b":2,"a":1}"#, br#"{"a":1,"b":2}"#),
    // 2. Control characters, JSON escapes, slash, backslash, and U+00E9.
    (
        br#"{"s":"\u0000\t\n\r\b\f\/\"\\","x":"\u00e9"}"#,
        "{\"s\":\"\\u0000\\t\\n\\r\\b\\f/\\\"\\\\\",\"x\":\"é\"}".as_bytes(),
    ),
    // 3. Non-BMP emoji.
    (
        br#"{"emoji":"\uD83D\uDE00"}"#,
        r#"{"emoji":"😀"}"#.as_bytes(),
    ),
    // 4. UTF-16 code-unit ordering.
    (
        br#"{"\uFFFF":1,"\uD83D\uDE00":2}"#,
        r#"{"😀":2,"￿":1}"#.as_bytes(),
    ),
    // 5. Number serialization, exponent form, and negative zero.
    (
        br#"{"n":1e+21,"z":-0,"f":1.5}"#,
        br#"{"f":1.5,"n":1e+21,"z":0}"#,
    ),
    // 6. Largest safe integer.
    (br#"{"n":9007199254740991}"#, br#"{"n":9007199254740991}"#),
    // 7. Nested objects and arrays.
    (
        br#"{"z":[3,{"b":null,"a":true},[]],"a":{}}"#,
        br#"{"a":{},"z":[3,{"a":true,"b":null},[]]}"#,
    ),
    // 8. Empty object.
    (br#"{}"#, br#"{}"#),
    // 9. Empty array.
    (br#"[]"#, br#"[]"#),
    // 10. Timestamp string is serialized as a string, without normalization.
    (
        br#"{"ts":"2026-11-30T00:00:00Z"}"#,
        br#"{"ts":"2026-11-30T00:00:00Z"}"#,
    ),
    // 11. NFC/NFD are preserved; JCS does not normalize Unicode.
    (
        br#"{"nfc":"\u00e9","nfd":"e\u0301"}"#,
        r#"{"nfc":"é","nfd":"é"}"#.as_bytes(),
    ),
];

#[test]
fn rfc8785_golden_vectors() {
    for (index, (input, expected)) in VECTORS.iter().enumerate() {
        let value: serde_json::Value =
            serde_json::from_slice(input).expect("valid JSON test vector");
        let actual = serde_jcs::to_vec(&value).expect("JCS serialization succeeds");

        assert_eq!(
            actual,
            *expected,
            "JCS golden vector #{} differs",
            index + 1
        );
    }
}
